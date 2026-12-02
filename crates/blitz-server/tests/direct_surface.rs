//! Zero-sandbox integration tests for Phase 1A direct-mode parity, raw-byte
//! ingress, capability table invariants, replay safety, post-revocation
//! authorization, confirmation enforcement, and direct-read budget/output
//! validation.
//!
//! Runs with `--no-default-features` (no `blitz-sandbox`, no sandbox binaries).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use blitz_core::dispatch::MAX_CONNECTIONS;
use blitz_core::ingress::{Canon, to_json};
use blitz_manifest::Manifest;
use blitz_server::jsonrpc::handle_jsonrpc_bytes;
use blitz_server::{
    ActionExecutor, BlitzService, CallContext, ClaimResult, ConfigError, ExecuteOutcome, Grant,
    Handler, HandlerError, MemoryReceiptStore, OperationId, Output, ReceiptRecord, ReceiptResolver,
    ReceiptStore, Refusal, RunLimits, Scope, Settlement, SurfaceConfig, SurfacePreset, WriteError,
    WriteSession, WriteSessionFactory,
};
use serde_json::{Map, Value, json};

fn direct_manifest() -> Manifest {
    let raw = json!({
        "manifest_version": "1",
        "server": {"name": "direct-demo", "revision": "1.0.0"},
        "operations": [
            {
                "name": "items.list",
                "kind": "read",
                "summary": "List items.",
                "input": {
                    "type": "object",
                    "properties": {
                        "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                    },
                    "additionalProperties": false
                },
                "output": {
                    "type": "object",
                    "properties": {
                        "items": {"type": "array", "items": {"type": "string"}},
                        "count": {"type": "integer"}
                    },
                    "required": ["items", "count"],
                    "additionalProperties": false
                },
                "numeric": {
                    "/input/limit": "int53",
                    "/output/count": "int53"
                },
                "scope": {"resource": "items"},
                "budgets": {"max_rows": 5, "max_bytes": 256, "timeout_ms": 2000},
                "direct_tool": {
                    "name": "items_list",
                    "description": "List items directly.",
                    "destructive": false,
                    "idempotent": true
                }
            },
            {
                "name": "items.tags",
                "kind": "read",
                "summary": "Return bare tag array.",
                "input": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                },
                "output": {
                    "type": "array",
                    "items": {"type": "string"}
                },
                "numeric": {},
                "scope": {"resource": "items"},
                "budgets": {"max_rows": 10, "max_bytes": 256, "timeout_ms": 2000},
                "direct_tool": {
                    "name": "items_tags",
                    "description": "List bare tag names.",
                    "destructive": false,
                    "idempotent": true
                }
            },
            {
                "name": "items.write",
                "kind": "action",
                "summary": "Write one item idempotently.",
                "input": {
                    "type": "object",
                    "properties": {
                        "key": {"type": "string", "minLength": 1},
                        "amount": {"type": "string"}
                    },
                    "required": ["key"],
                    "additionalProperties": false
                },
                "output": {
                    "type": "object",
                    "properties": {
                        "written": {"type": "string"}
                    },
                    "required": ["written"],
                    "additionalProperties": false
                },
                "numeric": {
                    "/input/amount": "decimal_string"
                },
                "scope": {"resource": "items"},
                "budgets": {"max_rows": 1, "max_bytes": 1024, "timeout_ms": 2000},
                "action": {
                    "guarantee": "idempotent_by_scoped_id",
                    "id_field": "/input/key",
                    "domain": "items",
                    "staged": false,
                    "requires_confirmation": false
                },
                "direct_tool": {
                    "name": "items_write",
                    "description": "Write an item.",
                    "destructive": true,
                    "idempotent": true
                }
            },
            {
                "name": "items.purge",
                "kind": "action",
                "summary": "Purge an item (requires confirmation).",
                "input": {
                    "type": "object",
                    "properties": {
                        "key": {"type": "string", "minLength": 1}
                    },
                    "required": ["key"],
                    "additionalProperties": false
                },
                "output": {
                    "type": "object",
                    "properties": {"purged": {"type": "string"}},
                    "required": ["purged"],
                    "additionalProperties": false
                },
                "numeric": {},
                "scope": {"resource": "items"},
                "budgets": {"max_rows": 1, "max_bytes": 1024, "timeout_ms": 2000},
                "action": {
                    "guarantee": "idempotent_by_scoped_id",
                    "id_field": "/input/key",
                    "domain": "items",
                    "staged": false,
                    "requires_confirmation": true
                },
                "direct_tool": {
                    "name": "items_purge",
                    "description": "Purge an item.",
                    "destructive": true,
                    "idempotent": true
                }
            }
        ]
    });
    blitz_manifest::parse(raw.to_string().as_bytes()).expect("manifest parses")
}

#[derive(Clone)]
enum ReadBehavior {
    Ok(Output),
    Err(String, SettlementKind),
    Sleep(Duration, Output),
    Panic,
}

#[derive(Clone)]
enum SettlementKind {
    Done,
    PendingFor(Duration),
    Unknown,
}

struct ConfigurableHandler {
    behavior: Mutex<ReadBehavior>,
}

impl ConfigurableHandler {
    fn new(behavior: ReadBehavior) -> Self {
        Self {
            behavior: Mutex::new(behavior),
        }
    }

    fn set(&self, behavior: ReadBehavior) {
        *self.behavior.lock().unwrap() = behavior;
    }
}

impl Handler for ConfigurableHandler {
    fn authorize(
        &self,
        grant: &Grant,
        _operation: &str,
        _arguments: &Canon,
        _deadline: Instant,
    ) -> Result<Scope, Refusal> {
        if grant.scopes.iter().any(|s| s == "tenant:A") {
            Ok(Scope {
                scopes: vec!["tenant:A".into()],
            })
        } else {
            Err(Refusal::PermissionDenied)
        }
    }

    fn call(
        &self,
        operation: &str,
        _arguments: &Canon,
        _ctx: &CallContext,
    ) -> Result<Output, HandlerError> {
        if operation == "items.tags" {
            let value = json!(["alpha", "beta"]);
            let bytes = value.to_string().len() as u64;
            return Ok(Output {
                value,
                rows: 2,
                bytes_read: bytes,
            });
        }
        let b = self.behavior.lock().unwrap().clone();
        match b {
            ReadBehavior::Ok(out) => Ok(out),
            ReadBehavior::Err(code, sk) => {
                let settlement = match sk {
                    SettlementKind::Done => Settlement::Done { rows: 0, bytes: 0 },
                    SettlementKind::PendingFor(d) => Settlement::PendingUntil(Instant::now() + d),
                    SettlementKind::Unknown => Settlement::Unknown,
                };
                Err(HandlerError { code, settlement })
            }
            ReadBehavior::Sleep(d, out) => {
                std::thread::sleep(d);
                Ok(out)
            }
            ReadBehavior::Panic => panic!("simulated handler crash"),
        }
    }
}

struct RecordingExecutor {
    calls: AtomicUsize,
    allow_confirm: AtomicBool,
    use_default_confirm: bool,
    delay: Duration,
}

impl RecordingExecutor {
    fn new(use_default_confirm: bool) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            allow_confirm: AtomicBool::new(false),
            use_default_confirm,
            delay: Duration::ZERO,
        }
    }
}

impl ActionExecutor for RecordingExecutor {
    fn authorize(
        &self,
        _action: &str,
        _arguments: &Canon,
        grant: &Grant,
        _deadline: Instant,
    ) -> Result<Scope, Refusal> {
        if grant.scopes.iter().any(|s| s == "tenant:A") {
            Ok(Scope {
                scopes: vec!["tenant:A".into()],
            })
        } else {
            Err(Refusal::PermissionDenied)
        }
    }

    fn confirm(
        &self,
        action: &str,
        arguments: &Canon,
        grant: &Grant,
        deadline: Instant,
    ) -> Result<(), WriteError> {
        if self.use_default_confirm {
            // Exercise default fail-closed contract.
            let _ = (action, arguments, grant, deadline);
            return Err(WriteError::non_retryable(
                "confirmation_required",
                "confirmation required",
            ));
        }
        if self.allow_confirm.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(WriteError::non_retryable(
                "confirmation_required",
                "target not confirmed",
            ))
        }
    }

    fn execute(
        &self,
        action: &str,
        arguments: &Canon,
        _operation: Option<&OperationId>,
        _grant: &Grant,
        _deadline: Instant,
    ) -> ExecuteOutcome {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        let args = to_json(arguments);
        let key = args["key"].as_str().unwrap_or_default().to_owned();
        match action {
            "items.write" => ExecuteOutcome::Done {
                value: json!({"written": key}),
                receipt: None,
            },
            "items.purge" => ExecuteOutcome::Done {
                value: json!({"purged": key}),
                receipt: None,
            },
            "billing.charge" => ExecuteOutcome::Done {
                value: json!({"charged": true}),
                receipt: None,
            },
            _ => ExecuteOutcome::Rejected {
                error: WriteError::non_retryable("not_found", "unknown action"),
                receipt: None,
            },
        }
    }
}

struct BareDefaultConfirmExecutor(AtomicUsize);

impl ActionExecutor for BareDefaultConfirmExecutor {
    fn authorize(
        &self,
        _action: &str,
        _arguments: &Canon,
        grant: &Grant,
        _deadline: Instant,
    ) -> Result<Scope, Refusal> {
        if grant.scopes.iter().any(|s| s == "tenant:A") {
            Ok(Scope {
                scopes: vec!["tenant:A".into()],
            })
        } else {
            Err(Refusal::PermissionDenied)
        }
    }

    fn execute(
        &self,
        _action: &str,
        arguments: &Canon,
        _operation: Option<&OperationId>,
        _grant: &Grant,
        _deadline: Instant,
    ) -> ExecuteOutcome {
        self.0.fetch_add(1, Ordering::SeqCst);
        let key = to_json(arguments)["key"].as_str().unwrap_or("").to_owned();
        ExecuteOutcome::Done {
            value: json!({"purged": key}),
            receipt: None,
        }
    }
}

struct DummySessionFactory;

impl WriteSessionFactory for DummySessionFactory {
    fn open(
        &self,
        _grant: &Grant,
        _operation: &OperationId,
        _fingerprint: &str,
    ) -> Result<Box<dyn WriteSession>, WriteError> {
        Err(WriteError::non_retryable(
            "runtime_unavailable",
            "no sandbox",
        ))
    }
}

struct ResolverOnly;

impl ReceiptResolver for ResolverOnly {
    fn resolve(
        &self,
        _grant: &Grant,
        operation: &OperationId,
        domain: Option<&str>,
    ) -> ReceiptRecord {
        ReceiptRecord::unknown(operation, domain)
    }
}

struct FailingCommitStore {
    inner: MemoryReceiptStore,
}

impl ReceiptStore for FailingCommitStore {
    fn claim_pending(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        fingerprint: &str,
    ) -> Result<ClaimResult, WriteError> {
        self.inner
            .claim_pending(scope_key, domain, operation, fingerprint)
    }

    fn commit(
        &self,
        _scope_key: &str,
        _domain: Option<&str>,
        _operation: &OperationId,
        _value: Value,
    ) -> Result<ReceiptRecord, WriteError> {
        Err(WriteError::retryable(
            "backend_error",
            "simulated receipt commit persistence failure",
        ))
    }

    fn abort(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
        error: WriteError,
    ) -> Result<ReceiptRecord, WriteError> {
        self.inner.abort(scope_key, domain, operation, error)
    }

    fn get(
        &self,
        scope_key: &str,
        domain: Option<&str>,
        operation: &OperationId,
    ) -> Result<Option<ReceiptRecord>, WriteError> {
        self.inner.get(scope_key, domain, operation)
    }
}

fn grant(rev: &str, scopes: &[&str]) -> Grant {
    Grant {
        session: "sess-direct".into(),
        revision: rev.into(),
        scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
    }
}

#[test]
fn direct_only_inventory_wire_contract_and_disabled_tool_rejection() {
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"items": ["a"], "count": 1}),
        rows: 1,
        bytes_read: 28,
    })));
    let exec = Arc::new(RecordingExecutor::new(false));
    let store = Arc::new(MemoryReceiptStore::new());
    let g = grant("1", &["tenant:A"]);

    let svc = BlitzService::direct_builder(
        direct_manifest(),
        handler,
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(exec)
    .with_receipt_store(store)
    .with_allow_ephemeral_receipts(true)
    .try_build()
    .expect("direct_builder builds cleanly without sandbox");

    let tools = svc.tools_json_for_grant(&g);
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "items_list",
            "items_tags",
            "items_write",
            "items_purge",
            "receipt"
        ]
    );

    // Direct action advertises ExecuteOutcome envelope, required operation, domain, and proven idempotentHint.
    let write_tool = tools.iter().find(|t| t["name"] == "items_write").unwrap();
    assert_eq!(write_tool["outputSchema"]["required"], json!(["outcome"]));
    assert!(
        write_tool["inputSchema"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("operation"))
    );
    assert!(
        write_tool["description"]
            .as_str()
            .unwrap()
            .contains("Receipt domain: items.")
    );
    // Ephemeral MemoryReceiptStore is NOT restart-durable, so idempotentHint stays false.
    assert_eq!(write_tool["annotations"]["idempotentHint"], false);

    // Disabled resident tools are rejected both directly and over JSON-RPC.
    for disabled in ["read", "execute", "status"] {
        assert_eq!(
            svc.call_tool_with_grant(&g, disabled, &Map::new(), None),
            Err("unknown_tool")
        );
        let req = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": disabled, "arguments": {}}
        });
        let reply = handle_jsonrpc_bytes(&svc, &g, req.to_string().as_bytes(), None, None);
        assert_eq!(reply.body.unwrap()["error"]["code"], -32602);
    }

    // Status reflects zero CodeAct read and enabled direct tools + receipts.
    let st = svc.status_with_grant(&g);
    assert_eq!(st["features"]["read"], false);
    assert_eq!(st["features"]["direct_tools"], true);
    assert_eq!(st["features"]["receipts"], true);

    // Non-object direct read omits structuredContent per MCP 2025-11-25.
    let tags_req = br#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"items_tags","arguments":{}}}"#;
    let tags_reply = handle_jsonrpc_bytes(&svc, &g, tags_req, None, None)
        .body
        .unwrap();
    assert_eq!(tags_reply["result"]["isError"], false);
    assert!(tags_reply["result"].get("structuredContent").is_none());
    assert_eq!(
        tags_reply["result"]["content"][0]["text"],
        r#"["alpha","beta"]"#
    );
}

#[test]
fn config_validation_rejects_reserved_names_collisions_and_impossible_modes() {
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({}),
        rows: 0,
        bytes_read: 2,
    })));
    let g = Arc::new(grant("1", &["tenant:A"]));

    // 1. Direct tool colliding with resident `receipt` (even when receipt is disabled!).
    let collide_receipt = blitz_manifest::parse(
        json!({
            "manifest_version": "1",
            "server": {"name": "bad", "revision": "1"},
            "operations": [{
                "name": "ops.poll",
                "kind": "action",
                "summary": "Collides with receipt.",
                "input": {"type": "object", "properties": {}, "additionalProperties": false},
                "output": {"type": "object", "properties": {}, "additionalProperties": false},
                "numeric": {},
                "scope": {"resource": "ops"},
                "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 1000},
                "action": {"guarantee": "none"},
                "direct_tool": {"name": "receipt", "destructive": true, "idempotent": false}
            }]
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let err = BlitzService::direct_builder(
        collide_receipt,
        handler.clone(),
        RunLimits::default(),
        g.clone(),
    )
    .with_receipt(false)
    .try_build()
    .err()
    .unwrap();
    assert_eq!(
        err,
        ConfigError::ReservedToolName {
            tool: "receipt".into(),
            reserved: "receipt".into()
        }
    );

    // 2. Direct tool colliding with prefixed resident `kv_receipt`.
    let collide_prefixed = blitz_manifest::parse(
        json!({
            "manifest_version": "1",
            "server": {"name": "bad", "revision": "1"},
            "operations": [{
                "name": "ops.poll",
                "kind": "read",
                "summary": "Collides with prefixed receipt.",
                "input": {"type": "object", "properties": {}, "additionalProperties": false},
                "output": {"type": "object", "properties": {}, "additionalProperties": false},
                "numeric": {},
                "scope": {"resource": "ops"},
                "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 1000},
                "direct_tool": {"name": "kv_receipt", "destructive": false, "idempotent": true}
            }]
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let err = BlitzService::direct_builder(
        collide_prefixed,
        handler.clone(),
        RunLimits::default(),
        g.clone(),
    )
    .with_surface(SurfaceConfig {
        tool_prefix: Some("kv_".into()),
        expose_direct_tools: true,
        ..SurfaceConfig::default()
    })
    .try_build()
    .err()
    .unwrap();
    assert_eq!(
        err,
        ConfigError::ReservedToolName {
            tool: "kv_receipt".into(),
            reserved: "kv_receipt".into()
        }
    );

    // 3. Direct action with business field named `operation`.
    let collide_op_field = blitz_manifest::parse(
        json!({
            "manifest_version": "1",
            "server": {"name": "bad", "revision": "1"},
            "operations": [{
                "name": "ops.run",
                "kind": "action",
                "summary": "Has business field named operation.",
                "input": {
                    "type": "object",
                    "properties": {"operation": {"type": "string"}},
                    "required": ["operation"],
                    "additionalProperties": false
                },
                "output": {"type": "object", "properties": {}, "additionalProperties": false},
                "numeric": {},
                "scope": {"resource": "ops"},
                "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 1000},
                "action": {"guarantee": "none"},
                "direct_tool": {"name": "ops_run", "destructive": true, "idempotent": false}
            }]
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let err = BlitzService::direct_builder(
        collide_op_field,
        handler.clone(),
        RunLimits::default(),
        g.clone(),
    )
    .try_build()
    .err()
    .unwrap();
    assert_eq!(
        err,
        ConfigError::DirectActionOperationCollision {
            operation: "ops.run".into(),
            tool: "ops_run".into()
        }
    );

    // 4. Requesting CodeAct read without runtime fails closed.
    let err = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        g.clone(),
    )
    .with_codeact_read(true)
    .try_build()
    .err()
    .unwrap();
    assert_eq!(err, ConfigError::CodeActRequiresRuntime);

    // 5. Registering WriteSessionFactory without runtime fails closed.
    let err = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        g.clone(),
    )
    .with_write_sessions(Arc::new(DummySessionFactory))
    .try_build()
    .err()
    .unwrap();
    assert_eq!(err, ConfigError::StagedWritesRequireRuntime);

    // 6. DirectOnly with unmarked action + executor fails closed instead of silently enabling `execute`.
    let unmarked = blitz_manifest::parse(
        json!({
            "manifest_version": "1",
            "server": {"name": "bad", "revision": "1"},
            "operations": [{
                "name": "ops.hidden_write",
                "kind": "action",
                "summary": "Unmarked action.",
                "input": {"type": "object", "properties": {}, "additionalProperties": false},
                "output": {"type": "object", "properties": {}, "additionalProperties": false},
                "numeric": {},
                "scope": {"resource": "ops"},
                "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 1000},
                "action": {"guarantee": "none"}
            }]
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let err = BlitzService::direct_builder(unmarked, handler, RunLimits::default(), g)
        .with_preset(SurfacePreset::DirectOnly)
        .with_action_executor(Arc::new(RecordingExecutor::new(false)))
        .try_build()
        .err()
        .unwrap();
    assert_eq!(
        err,
        ConfigError::DirectOnlyUnmarkedAction {
            operation: "ops.hidden_write".into()
        }
    );
}

#[test]
fn raw_byte_ingress_rejects_duplicate_keys_negative_zero_and_spec_vectors() {
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"items": [], "count": 0}),
        rows: 0,
        bytes_read: 22,
    })));
    let exec = Arc::new(RecordingExecutor::new(false));
    let store = Arc::new(MemoryReceiptStore::new());
    let g = grant("1", &["tenant:A"]);
    let svc = BlitzService::direct_builder(
        direct_manifest(),
        handler,
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(exec)
    .with_receipt_store(store)
    .with_allow_ephemeral_receipts(true)
    .with_execute(true)
    .build();

    // Duplicate key inside direct-tool arguments caught BEFORE serde_json decoding!
    let dup = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"items_list","arguments":{"limit":1,"limit":2}}}"#;
    let reply = handle_jsonrpc_bytes(&svc, &g, dup, None, None)
        .body
        .unwrap();
    assert_eq!(reply["error"]["code"], -32700);
    assert_eq!(reply["error"]["data"]["code"], "duplicate_key");

    // Lone UTF-16 surrogate caught BEFORE serde_json decoding!
    let surrogate = br#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"items_write","arguments":{"key":"\uD800","operation":"op-1"}}}"#;
    let reply = handle_jsonrpc_bytes(&svc, &g, surrogate, None, None)
        .body
        .unwrap();
    assert_eq!(reply["error"]["code"], -32700);
    assert_eq!(reply["error"]["data"]["code"], "lone_surrogate");

    // Raw numeric spelling `1.0` rejected as `not_int53` on direct read!
    let float_int = br#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"items_list","arguments":{"limit":1.0}}}"#;
    let reply = handle_jsonrpc_bytes(&svc, &g, float_int, None, None)
        .body
        .unwrap();
    assert_eq!(reply["result"]["isError"], true);
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"],
        "not_int53"
    );

    // Negative zero `-0` rejected as `negative_zero`!
    let neg_zero = br#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"items_list","arguments":{"limit":-0}}}"#;
    let reply = handle_jsonrpc_bytes(&svc, &g, neg_zero, None, None)
        .body
        .unwrap();
    assert_eq!(reply["result"]["isError"], true);
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"],
        "negative_zero"
    );

    // Invalid decimal_string on direct action and generic execute both rejected!
    let bad_dec = br#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"items_write","arguments":{"key":"k1","amount":"01.50","operation":"op-dec"}}}"#;
    let reply = handle_jsonrpc_bytes(&svc, &g, bad_dec, None, None)
        .body
        .unwrap();
    assert_eq!(reply["result"]["isError"], true);
    assert_eq!(
        reply["result"]["structuredContent"]["error"]["code"],
        "not_decimal_string"
    );

    // Run every spec encoding vector through handle_jsonrpc_bytes on a matching direct read.
    let vec_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spec/vectors/encoding/v1.json");
    let vec_doc: Value =
        serde_json::from_slice(&std::fs::read(&vec_path).expect("encoding vectors exist")).unwrap();
    let numeric: BTreeMap<String, Value> = vec_doc["numeric"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, v)| v.as_str() != Some("protocol_number"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let vec_manifest = blitz_manifest::parse(
        json!({
            "manifest_version": "1",
            "server": {"name": "vec-test", "revision": "1"},
            "operations": [{
                "name": "orders.search",
                "kind": "read",
                "summary": "Spec encoding vector harness.",
                "input": {
                    "type": "object",
                    "properties": {
                        "limit": {"type": ["integer", "null"]},
                        "amount": {"type": ["string", "null"]},
                        "id": {"type": ["string", "null"]},
                        "ids": {"type": ["array", "null"], "items": {"type": ["integer", "null"]}}
                    },
                    "additionalProperties": true
                },
                "output": {"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"], "additionalProperties": false},
                "numeric": numeric,
                "scope": {"resource": "orders"},
                "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 2000},
                "direct_tool": {"name": "orders_search", "destructive": false, "idempotent": true}
            }]
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let vec_handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"ok": true}),
        rows: 1,
        bytes_read: 11,
    })));
    let vec_svc = BlitzService::direct_builder(
        vec_manifest,
        vec_handler,
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .build();

    for v in vec_doc["vectors"].as_array().unwrap() {
        let Some(raw_str) = v.get("raw").and_then(Value::as_str) else {
            // Skip raw_base64 invalid-UTF8 vector here; test invalid UTF-8 directly below.
            continue;
        };
        let mut envelope = Vec::new();
        envelope.extend_from_slice(
            br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"orders_search","arguments":"#,
        );
        envelope.extend_from_slice(raw_str.as_bytes());
        envelope.extend_from_slice(br#"}}"#);

        let reply = handle_jsonrpc_bytes(&vec_svc, &g, &envelope, None, None)
            .body
            .unwrap();
        let expect = v["expect"].as_str().unwrap();
        if expect == "accept" {
            assert_eq!(
                reply["result"]["isError"], false,
                "vector {} should accept: {reply}",
                v["id"]
            );
        } else {
            let rejected =
                reply.get("error").is_some() || reply["result"]["isError"].as_bool() == Some(true);
            assert!(
                rejected,
                "vector {} ({}) must be rejected: {reply}",
                v["id"], v["reason"]
            );
        }
    }

    // Invalid UTF-8 rejected at raw byte ingress.
    let bad_utf8 = b"{\"jsonrpc\":\"2.0\",\"id\":1,\xff}";
    let reply = handle_jsonrpc_bytes(&vec_svc, &g, bad_utf8, None, None)
        .body
        .unwrap();
    assert_eq!(reply["error"]["data"]["code"], "invalid_utf8");
}

#[test]
fn direct_read_enforces_budgets_output_validation_deadline_and_settlement_capacity() {
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"items": ["ok"], "count": 1}),
        rows: 1,
        bytes_read: 26,
    })));
    let g = grant("1", &["tenant:A"]);
    let svc = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits {
            timeout: Duration::from_millis(200),
            rows: 5,
            bytes: 256,
            max_output: 256,
            ..RunLimits::default()
        },
        Arc::new(g.clone()),
    )
    .build();

    // 1. Excess rows withheld.
    handler.set(ReadBehavior::Ok(Output {
        value: json!({"items": ["a"], "count": 1}),
        rows: 6,
        bytes_read: 26,
    }));
    let res = svc
        .call_tool_with_grant(&g, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(res["error"]["code"], "budget_exhausted");
    assert!(res.get("items").is_none());

    // 2. Excess bytes_read withheld.
    handler.set(ReadBehavior::Ok(Output {
        value: json!({"items": ["a"], "count": 1}),
        rows: 1,
        bytes_read: 300,
    }));
    let res = svc
        .call_tool_with_grant(&g, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(res["error"]["code"], "budget_exhausted");

    // 3. Oversized encoded output withheld with result_too_large.
    handler.set(ReadBehavior::Ok(Output {
        value: json!({"items": ["x".repeat(300)], "count": 1}),
        rows: 1,
        bytes_read: 10,
    }));
    let res = svc
        .call_tool_with_grant(&g, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(res["error"]["code"], "result_too_large");

    // 4. Schema-invalid output withheld with backend_error.
    handler.set(ReadBehavior::Ok(Output {
        value: json!({"wrong_field": true}),
        rows: 1,
        bytes_read: 20,
    }));
    let res = svc
        .call_tool_with_grant(&g, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(res["error"]["code"], "backend_error");

    // 5. Late handler output withheld with deadline_exceeded.
    handler.set(ReadBehavior::Sleep(
        Duration::from_millis(250),
        Output {
            value: json!({"items": ["late"], "count": 1}),
            rows: 1,
            bytes_read: 28,
        },
    ));
    let res = svc
        .call_tool_with_grant(&g, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(res["error"]["code"], "deadline_exceeded");

    // 6. Arbitrary internal error code sanitized to backend_error.
    handler.set(ReadBehavior::Err(
        "postgres_internal_secret_err".into(),
        SettlementKind::Done,
    ));
    let res = svc
        .call_tool_with_grant(&g, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(res["error"]["code"], "backend_error");
    assert_eq!(svc.direct_capacity().in_use(), 0);

    // 7. PendingUntil holds permits until expiry, then sweeps cleanly.
    handler.set(ReadBehavior::Err(
        "deadline_exceeded".into(),
        SettlementKind::PendingFor(Duration::from_millis(80)),
    ));
    for _ in 0..MAX_CONNECTIONS {
        let r = svc
            .call_tool_with_grant(&g, "items_list", &Map::new(), None)
            .unwrap();
        assert_eq!(r["error"]["code"], "deadline_exceeded");
    }
    assert_eq!(svc.direct_capacity().in_use(), MAX_CONNECTIONS);
    let cap_refused = svc
        .call_tool_with_grant(&g, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(cap_refused["error"]["code"], "capacity");

    std::thread::sleep(Duration::from_millis(100));
    handler.set(ReadBehavior::Ok(Output {
        value: json!({"items": ["recovered"], "count": 1}),
        rows: 1,
        bytes_read: 32,
    }));
    let recovered = svc
        .call_tool_with_grant(&g, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(recovered["items"], json!(["recovered"]));
    assert_eq!(svc.direct_capacity().in_use(), 0);

    // 8. Settlement::Unknown and handler panic each hold a permit permanently (fail-closed).
    handler.set(ReadBehavior::Err(
        "backend_error".into(),
        SettlementKind::Unknown,
    ));
    let unknown_settled = svc
        .call_tool_with_grant(&g, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(unknown_settled["error"]["code"], "backend_error");
    assert_eq!(svc.direct_capacity().in_use(), 1);

    handler.set(ReadBehavior::Panic);
    let panicked = svc
        .call_tool_with_grant(&g, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(panicked["error"]["code"], "backend_error");
    assert_eq!(svc.direct_capacity().in_use(), 2);
}

#[test]
fn replay_safety_commit_failure_and_concurrent_cross_route_dedup() {
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"items": [], "count": 0}),
        rows: 0,
        bytes_read: 22,
    })));
    let g = grant("1", &["tenant:A"]);

    // 1. Resolver-only without ReceiptStore refuses replay-safe actions.
    let exec_no_store = Arc::new(RecordingExecutor::new(false));
    let svc_no_store = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(exec_no_store.clone())
    .with_receipt_resolver(Arc::new(ResolverOnly))
    .build();
    let tools = svc_no_store.tools_json_for_grant(&g);
    let write_tool = tools.iter().find(|t| t["name"] == "items_write").unwrap();
    assert_eq!(write_tool["annotations"]["idempotentHint"], false);

    let mut args = Map::new();
    args.insert("key".into(), json!("k1"));
    args.insert("operation".into(), json!("op-1"));
    let res = svc_no_store
        .call_tool_with_grant(&g, "items_write", &args, None)
        .unwrap();
    assert_eq!(res["outcome"], "rejected");
    assert_eq!(res["error"]["code"], "runtime_unavailable");
    assert_eq!(exec_no_store.calls.load(Ordering::SeqCst), 0);

    // 2. Missing operation ID on replay-safe action is rejected before dispatch.
    let exec = Arc::new(RecordingExecutor::new(false));
    let store = Arc::new(MemoryReceiptStore::new());
    let svc = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(exec.clone())
    .with_receipt_store(store)
    .with_allow_ephemeral_receipts(true)
    .with_execute(true)
    .build();
    let mut missing_op = Map::new();
    missing_op.insert("key".into(), json!("k1"));
    let res = svc
        .call_tool_with_grant(&g, "items_write", &missing_op, None)
        .unwrap();
    assert_eq!(res["outcome"], "rejected");
    assert_eq!(res["error"]["code"], "invalid_argument");
    assert_eq!(exec.calls.load(Ordering::SeqCst), 0);

    // 3. Receipt commit failure after executor succeeds surfaces `unknown` (never discards error).
    let exec_fail_commit = Arc::new(RecordingExecutor::new(false));
    let svc_fail_commit = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(exec_fail_commit.clone())
    .with_receipt_store(Arc::new(FailingCommitStore {
        inner: MemoryReceiptStore::new(),
    }))
    .with_allow_ephemeral_receipts(true)
    .build();
    let res = svc_fail_commit
        .call_tool_with_grant(&g, "items_write", &args, None)
        .unwrap();
    assert_eq!(res["outcome"], "unknown");
    assert_eq!(res["operation"], "op-1");
    assert_eq!(res["domain"], "items");
    assert_eq!(exec_fail_commit.calls.load(Ordering::SeqCst), 1);

    // 4. Concurrent retries across direct tool AND generic `execute` execute once.
    let mut slow_exec = RecordingExecutor::new(false);
    slow_exec.delay = Duration::from_millis(60);
    let slow_exec = Arc::new(slow_exec);
    let svc_conc = BlitzService::direct_builder(
        direct_manifest(),
        handler,
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(slow_exec.clone())
    .with_receipt_store(Arc::new(MemoryReceiptStore::new()))
    .with_allow_ephemeral_receipts(true)
    .with_execute(true)
    .build();

    let barrier = Arc::new(Barrier::new(2));
    let s1 = svc_conc.clone();
    let g1 = g.clone();
    let b1 = barrier.clone();
    let t1 = std::thread::spawn(move || {
        let mut a = Map::new();
        a.insert("key".into(), json!("shared-k"));
        a.insert("operation".into(), json!("op-conc-1"));
        b1.wait();
        s1.call_tool_with_grant(&g1, "items_write", &a, None)
            .unwrap()
    });
    let s2 = svc_conc.clone();
    let g2 = g.clone();
    let b2 = barrier.clone();
    let t2 = std::thread::spawn(move || {
        let mut a = Map::new();
        a.insert("action".into(), json!("items.write"));
        a.insert("arguments".into(), json!({"key": "shared-k"}));
        a.insert("operation".into(), json!("op-conc-1"));
        b2.wait();
        s2.call_tool_with_grant(&g2, "execute", &a, None).unwrap()
    });
    let r1 = t1.join().unwrap();
    let r2 = t2.join().unwrap();
    assert_eq!(slow_exec.calls.load(Ordering::SeqCst), 1);
    let outcomes = [
        r1["outcome"].as_str().unwrap(),
        r2["outcome"].as_str().unwrap(),
    ];
    assert!(outcomes.contains(&"done"));
    assert!(outcomes.iter().all(|o| matches!(*o, "done" | "pending")));

    // After settlement, generic execute replay returns committed without a 2nd execution.
    let mut replay_exec = Map::new();
    replay_exec.insert("action".into(), json!("items.write"));
    replay_exec.insert("arguments".into(), json!({"key": "shared-k"}));
    replay_exec.insert("operation".into(), json!("op-conc-1"));
    let replay = svc_conc
        .call_tool_with_grant(&g, "execute", &replay_exec, None)
        .unwrap();
    assert_eq!(replay["outcome"], "done");
    assert_eq!(replay["value"]["written"], "shared-k");
    assert_eq!(slow_exec.calls.load(Ordering::SeqCst), 1);

    // Same operation ID with different arguments returns operation_conflict.
    let mut conflict = Map::new();
    conflict.insert("key".into(), json!("different-k"));
    conflict.insert("operation".into(), json!("op-conc-1"));
    let conf_res = svc_conc
        .call_tool_with_grant(&g, "items_write", &conflict, None)
        .unwrap();
    assert_eq!(conf_res["outcome"], "rejected");
    assert_eq!(conf_res["error"]["code"], "operation_conflict");
}

#[test]
fn post_revocation_blocks_disclosure_and_keeps_dedup_stable_across_revisions() {
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"items": [], "count": 0}),
        rows: 0,
        bytes_read: 22,
    })));
    let exec = Arc::new(RecordingExecutor::new(false));
    let store = Arc::new(MemoryReceiptStore::new());
    let g_r1 = grant("r1", &["tenant:A"]);

    let svc = BlitzService::direct_builder(
        direct_manifest(),
        handler,
        RunLimits::default(),
        Arc::new(g_r1.clone()),
    )
    .with_action_executor(exec.clone())
    .with_receipt_store(store)
    .with_allow_ephemeral_receipts(true)
    .with_receipt_authorizer(Arc::new(|g, _op, _dom| {
        if g.scopes.iter().any(|s| s == "tenant:A") {
            Ok(())
        } else {
            Err(Refusal::PermissionDenied)
        }
    }))
    .build();

    let mut write_args = Map::new();
    write_args.insert("key".into(), json!("secret-item"));
    write_args.insert("operation".into(), json!("op-rev-1"));
    let first = svc
        .call_tool_with_grant(&g_r1, "items_write", &write_args, None)
        .unwrap();
    assert_eq!(first["outcome"], "done");
    assert_eq!(exec.calls.load(Ordering::SeqCst), 1);

    // 1. Revoked grant (empty scopes): receipt lookup refused and discloses nothing.
    let g_empty = grant("r2", &[]);
    let mut rcpt_args = Map::new();
    rcpt_args.insert("operation".into(), json!("op-rev-1"));
    rcpt_args.insert("domain".into(), json!("items"));
    let denied_empty = svc.receipt_with_grant(&g_empty, &rcpt_args);
    assert_eq!(denied_empty["error"]["code"], "permission_denied");
    assert!(denied_empty.get("value").is_none());

    // 2. Narrowed grant (tenant:B only): BOTH receipt lookup AND replay refused without disclosure!
    let g_other = grant("r2", &["tenant:B"]);
    let denied_rcpt = svc.receipt_with_grant(&g_other, &rcpt_args);
    assert_eq!(denied_rcpt["error"]["code"], "permission_denied");
    assert!(denied_rcpt.get("value").is_none());

    let denied_replay = svc
        .call_tool_with_grant(&g_other, "items_write", &write_args, None)
        .unwrap();
    assert_eq!(denied_replay["outcome"], "rejected");
    assert_eq!(denied_replay["error"]["code"], "permission_denied");
    assert!(denied_replay.get("value").is_none());
    assert_eq!(exec.calls.load(Ordering::SeqCst), 1);

    // 3. Re-authorized under new grant revision `r3`: replay deduplicates cleanly (no 2nd write!).
    let g_r3 = grant("r3", &["tenant:A"]);
    let replayed = svc
        .call_tool_with_grant(&g_r3, "items_write", &write_args, None)
        .unwrap();
    assert_eq!(replayed["outcome"], "done");
    assert_eq!(replayed["value"]["written"], "secret-item");
    assert_eq!(exec.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn confirmation_gate_fails_closed_by_default_and_admits_when_confirmed() {
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"items": [], "count": 0}),
        rows: 0,
        bytes_read: 22,
    })));
    let g = grant("1", &["tenant:A"]);

    // 1. Executor without custom confirm() refuses requires_confirmation:true before claim/dispatch.
    let bare = Arc::new(BareDefaultConfirmExecutor(AtomicUsize::new(0)));
    let store1 = Arc::new(MemoryReceiptStore::new());
    let svc1 = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(bare.clone())
    .with_receipt_store(store1.clone())
    .with_allow_ephemeral_receipts(true)
    .build();

    let mut purge = Map::new();
    purge.insert("key".into(), json!("k-danger"));
    purge.insert("operation".into(), json!("op-purge-1"));
    let denied = svc1
        .call_tool_with_grant(&g, "items_purge", &purge, None)
        .unwrap();
    assert_eq!(denied["outcome"], "rejected");
    assert_eq!(denied["error"]["code"], "confirmation_required");
    assert_eq!(bare.0.load(Ordering::SeqCst), 0);
    // Refusal before claim left no polluted receipt.
    assert!(
        store1
            .get(
                &g.session,
                Some("items"),
                &OperationId::parse("op-purge-1").unwrap()
            )
            .unwrap()
            .is_none()
    );

    // 2. Executor with explicit confirm() denies when unconfirmed and admits once confirmed.
    let exec = Arc::new(RecordingExecutor::new(false));
    let svc2 = BlitzService::direct_builder(
        direct_manifest(),
        handler,
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(exec.clone())
    .with_receipt_store(Arc::new(MemoryReceiptStore::new()))
    .with_allow_ephemeral_receipts(true)
    .build();

    let unconfirmed = svc2
        .call_tool_with_grant(&g, "items_purge", &purge, None)
        .unwrap();
    assert_eq!(unconfirmed["outcome"], "rejected");
    assert_eq!(unconfirmed["error"]["code"], "confirmation_required");
    assert_eq!(exec.calls.load(Ordering::SeqCst), 0);

    exec.allow_confirm.store(true, Ordering::SeqCst);
    let confirmed = svc2
        .call_tool_with_grant(&g, "items_purge", &purge, None)
        .unwrap();
    assert_eq!(confirmed["outcome"], "done");
    assert_eq!(confirmed["value"]["purged"], "k-danger");
    assert_eq!(exec.calls.load(Ordering::SeqCst), 1);
}

fn multi_tenant_manifest() -> Manifest {
    blitz_manifest::parse(
        json!({
            "manifest_version": "1",
            "server": {"name": "multi-demo", "revision": "1"},
            "operations": [
                {
                    "name": "health.ping",
                    "kind": "read",
                    "summary": "Public health check.",
                    "input": {"type": "object", "properties": {}, "additionalProperties": false},
                    "output": {"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"], "additionalProperties": false},
                    "numeric": {},
                    "scope": {"resource": "health"},
                    "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 1000},
                    "direct_tool": {"name": "health_ping", "destructive": false, "idempotent": true}
                },
                {
                    "name": "admin.secret_audit",
                    "kind": "read",
                    "summary": "Restricted admin audit trail.",
                    "input": {"type": "object", "properties": {}, "additionalProperties": false},
                    "output": {"type": "object", "properties": {"entries": {"type": "array"}}, "required": ["entries"], "additionalProperties": false},
                    "numeric": {},
                    "scope": {"resource": "admin"},
                    "budgets": {"max_rows": 10, "max_bytes": 4096, "timeout_ms": 1000},
                    "direct_tool": {"name": "admin_secret_audit", "destructive": false, "idempotent": true}
                },
                {
                    "name": "billing.charge",
                    "kind": "action",
                    "summary": "Charge an account with decimal amount.",
                    "input": {
                        "type": "object",
                        "properties": {
                            "account_id": {"type": "string", "minLength": 1},
                            "amount": {"type": "string"},
                            "count": {"type": "integer", "minimum": 1},
                            "tags": {"type": "array", "items": {"type": "string"}, "minItems": 1}
                        },
                        "required": ["account_id", "amount", "count", "tags"],
                        "additionalProperties": false
                    },
                    "output": {"type": "object", "properties": {"charged": {"type": "boolean"}}, "required": ["charged"], "additionalProperties": false},
                    "numeric": {"/input/amount": "decimal_string", "/input/count": "int53"},
                    "scope": {"resource": "billing"},
                    "budgets": {"max_rows": 1, "max_bytes": 1024, "timeout_ms": 2000},
                    "action": {"guarantee": "idempotent_by_scoped_id", "id_field": "/input/account_id", "domain": "billing"},
                    "direct_tool": {"name": "billing_charge", "destructive": false, "idempotent": true}
                }
            ]
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap()
}

#[test]
fn discovery_authorization_isolates_help_sdk_resources_tools_and_view_cache() {
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"ok": true}),
        rows: 1,
        bytes_read: 16,
    })));
    let exec = Arc::new(RecordingExecutor::new(false));
    let store = Arc::new(MemoryReceiptStore::new());
    let tenant_a = Grant {
        session: "sess-a".into(),
        revision: "1".into(),
        scopes: vec!["role:public".into()],
    };
    let tenant_a2 = Grant {
        session: "sess-a2".into(),
        revision: "2".into(),
        scopes: vec!["role:public".into()],
    };
    let admin = Grant {
        session: "sess-admin".into(),
        revision: "1".into(),
        scopes: vec!["role:public".into(), "role:admin".into()],
    };

    let auth: blitz_server::DiscoveryAuthorizer = Arc::new(|g, op_name| {
        if op_name.starts_with("admin.") {
            g.scopes.iter().any(|s| s == "role:admin")
        } else {
            g.scopes.iter().any(|s| s == "role:public")
        }
    });

    let svc = BlitzService::direct_builder(
        multi_tenant_manifest(),
        handler,
        RunLimits::default(),
        Arc::new(tenant_a.clone()),
    )
    .with_action_executor(exec)
    .with_receipt_store(store)
    .with_allow_ephemeral_receipts(true)
    .with_discovery_authorizer(auth)
    .with_surface(SurfaceConfig {
        sdk_resource_uri: Some("multi://sdk/v1".into()),
        expose_direct_tools: true,
        ..SurfaceConfig::default()
    })
    .build();

    // 1. tools/list hides admin_secret_audit from tenant_a, shows it to admin.
    let tools_a: Vec<String> = svc
        .tools_json_for_grant(&tenant_a)
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(tools_a.contains(&"health_ping".to_owned()));
    assert!(!tools_a.contains(&"admin_secret_audit".to_owned()));

    let tools_admin: Vec<String> = svc
        .tools_json_for_grant(&admin)
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(tools_admin.contains(&"admin_secret_audit".to_owned()));

    // 2. help("index"), help("admin"), help("sdk"), resources/read never leak admin to tenant_a.
    let idx_a = svc.help_with_grant(&tenant_a, "index");
    assert!(!idx_a.to_string().contains("admin"));
    let idx_admin = svc.help_with_grant(&admin, "index");
    assert!(idx_admin.to_string().contains("admin"));

    // View-keyed cache produces distinct revisions for different views and identical revision for same view.
    let idx_a2 = svc.help_with_grant(&tenant_a2, "index");
    assert_eq!(idx_a["revision"], idx_a2["revision"]);
    assert_ne!(idx_a["revision"], idx_admin["revision"]);
    assert_eq!(
        svc.status_with_grant(&tenant_a)["help_revision"],
        idx_a["revision"]
    );
    assert_eq!(
        svc.status_with_grant(&admin)["help_revision"],
        idx_admin["revision"]
    );

    let denied_topic = svc.help_with_grant(&tenant_a, "admin");
    assert_eq!(denied_topic["error"]["code"], "invalid_help");
    assert!(!denied_topic.to_string().contains("admin"));

    let sdk_a = svc.help_with_grant(&tenant_a, "sdk");
    assert!(!sdk_a["sdk"].as_str().unwrap().contains("secret_audit"));
    let sdk_admin = svc.help_with_grant(&admin, "sdk");
    assert!(sdk_admin["sdk"].as_str().unwrap().contains("secret_audit"));

    // JSON-RPC resources/read respects caller's grant.
    let read_res_req =
        br#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"multi://sdk/v1"}}"#;
    let res_a = handle_jsonrpc_bytes(&svc, &tenant_a, read_res_req, None, None)
        .body
        .unwrap();
    assert!(
        !res_a["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("secret_audit")
    );
    let res_admin = handle_jsonrpc_bytes(&svc, &admin, read_res_req, None, None)
        .body
        .unwrap();
    assert!(
        res_admin["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("secret_audit")
    );
}

#[test]
fn strict_mode_execute_schema_and_explicit_null_matrix() {
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"items": [], "count": 0}),
        rows: 0,
        bytes_read: 22,
    })));
    let exec = Arc::new(RecordingExecutor::new(false));
    let store = Arc::new(MemoryReceiptStore::new());
    let g = grant("1", &["tenant:A"]);
    let svc = BlitzService::direct_builder(
        direct_manifest(),
        handler,
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(exec.clone())
    .with_receipt_store(store)
    .with_allow_ephemeral_receipts(true)
    .with_execute(true)
    .build();

    // Action-only execute emits a flat object schema without oneOf.
    let tools = svc.tools_json_for_grant(&g);
    let execute_tool = tools
        .iter()
        .find(|t| t["name"] == "execute")
        .expect("execute tool advertised");
    assert_eq!(execute_tool["inputSchema"]["type"], "object");
    assert!(execute_tool["inputSchema"].get("oneOf").is_none());
    assert_eq!(
        execute_tool["inputSchema"]["required"],
        json!(["action", "arguments"])
    );

    // Explicit `null` on inactive program fields is accepted cleanly.
    let strict_action = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"execute","arguments":{"action":"items.write","arguments":{"key":"strict-k","amount":"1.50"},"operation":"op-strict-1","program":null,"language":null,"format":null,"timeout_ms":null}}}"#;
    let ok = handle_jsonrpc_bytes(&svc, &g, strict_action, None, None)
        .body
        .unwrap();
    assert_eq!(ok["result"]["isError"], false);
    assert_eq!(ok["result"]["structuredContent"]["outcome"], "done");

    // Non-null inactive field or unknown key (even null) or all-null is rejected.
    let both_modes = br#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"execute","arguments":{"action":"items.write","arguments":{"key":"k"},"program":"return 1;","operation":"op-strict-2"}}}"#;
    let r1 = handle_jsonrpc_bytes(&svc, &g, both_modes, None, None)
        .body
        .unwrap();
    assert_eq!(
        r1["result"]["structuredContent"]["error"]["code"],
        "invalid_argument"
    );

    let all_null = br#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"execute","arguments":{"action":null,"program":null}}}"#;
    let r2 = handle_jsonrpc_bytes(&svc, &g, all_null, None, None)
        .body
        .unwrap();
    assert_eq!(
        r2["result"]["structuredContent"]["error"]["code"],
        "invalid_argument"
    );

    let unknown_null = br#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"execute","arguments":{"action":"items.write","arguments":{"key":"k"},"operation":"op-strict-3","bogus":null}}}"#;
    let r3 = handle_jsonrpc_bytes(&svc, &g, unknown_null, None, None)
        .body
        .unwrap();
    assert_eq!(
        r3["result"]["structuredContent"]["error"]["code"],
        "invalid_argument"
    );
}

#[test]
fn synthetic_action_examples_execute_end_to_end() {
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"ok": true}),
        rows: 1,
        bytes_read: 16,
    })));
    let exec = Arc::new(RecordingExecutor::new(false));
    let store = Arc::new(MemoryReceiptStore::new());
    let g = Grant {
        session: "sess-ex".into(),
        revision: "1".into(),
        scopes: vec!["tenant:A".into(), "role:public".into()],
    };
    let svc = BlitzService::direct_builder(
        multi_tenant_manifest(),
        handler,
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(exec)
    .with_receipt_store(store)
    .with_allow_ephemeral_receipts(true)
    .with_execute(true)
    .build();

    let billing_help = svc.help_with_grant(&g, "billing");
    let example = billing_help["actions"][0]["example"]
        .as_object()
        .expect("billing.charge should include a validated synthetic example");
    assert_eq!(example["action"], "billing.charge");
    assert_eq!(example["operation"], "op-example-1");
    assert_eq!(example["arguments"]["amount"], "1.00");
    assert_eq!(example["arguments"]["count"], 1);
    assert!(example["arguments"]["tags"].as_array().unwrap().len() == 1);

    // Feed the generated example directly into `execute`!
    let exec_res = svc.execute_with_grant(&g, example, None);
    assert_eq!(exec_res["outcome"], "done");
}

#[cfg(feature = "preview")]
#[test]
fn preview_batch_and_search_help_enforce_auth_and_byte_budget() {
    // Construct a manifest with 10 topics (2 restricted) to test batch truncation & search filtering.
    let mut ops = Vec::new();
    for i in 0..8 {
        ops.push(json!({
            "name": format!("topic{i}.inspect"),
            "kind": "read",
            "summary": format!("Inspect resource group {i} with detailed metadata {}.", "x".repeat(120)),
            "input": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "a".repeat(200)},
                    "filter": {"type": "string", "description": "b".repeat(200)},
                    "cursor": {"type": "string", "description": "c".repeat(200)}
                },
                "required": ["id"],
                "additionalProperties": false
            },
            "output": {"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"], "additionalProperties": false},
            "numeric": {},
            "scope": {"resource": "public"},
            "budgets": {"max_rows": 10, "max_bytes": 1024, "timeout_ms": 1000}
        }));
    }
    ops.push(json!({
        "name": "secret.inspect",
        "kind": "read",
        "summary": "Restricted secret inspect operation.",
        "input": {"type": "object", "properties": {}, "additionalProperties": false},
        "output": {"type": "object", "properties": {}, "additionalProperties": false},
        "numeric": {},
        "scope": {"resource": "secret"},
        "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 1000}
    }));

    let manifest = blitz_manifest::parse(
        json!({
            "manifest_version": "1",
            "server": {"name": "preview-demo", "revision": "1"},
            "operations": ops
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"ok": true}),
        rows: 1,
        bytes_read: 16,
    })));
    let g_user = Grant {
        session: "sess-u".into(),
        revision: "1".into(),
        scopes: vec!["role:user".into()],
    };
    let auth: blitz_server::DiscoveryAuthorizer = Arc::new(|g, op_name| {
        if op_name.starts_with("secret.") {
            g.scopes.iter().any(|s| s == "role:admin")
        } else {
            true
        }
    });

    let svc = BlitzService::direct_builder(
        manifest,
        handler,
        RunLimits::default(),
        Arc::new(g_user.clone()),
    )
    .with_discovery_authorizer(auth)
    .with_exact_help(true)
    .build();

    // 1. search:inspect returns only authorized matches (never secret.inspect).
    let search = svc.help_with_grant(&g_user, "search:inspect");
    assert_eq!(search["matched"], "search");
    assert!(!search.to_string().contains("secret.inspect"));
    assert_eq!(search["total_matches"], 8);

    // 2. Comma batch across 8 topics stays under byte budget and emits continuation `remaining`.
    let batch = svc.help_with_grant(
        &g_user,
        "topic0,topic1,topic2,topic3,topic4,topic5,topic6,topic7",
    );
    assert_eq!(batch["matched"], "batch");
    let batch_bytes = serde_json::to_vec(&batch).unwrap().len();
    assert!(
        batch_bytes <= 6 * 1024 + 512,
        "batch payload should stay bounded: {batch_bytes}"
    );
    let entries = batch["entries"].as_object().unwrap();
    assert!(!entries.is_empty());
    let remaining = batch["remaining"].as_array().unwrap();
    assert_eq!(entries.len() + remaining.len(), 8);

    // 3. Batch requesting an unauthorized selector fails closed without leaking it.
    let bad_batch = svc.help_with_grant(&g_user, "topic0,secret");
    assert_eq!(bad_batch["error"]["code"], "invalid_help");
    assert!(!bad_batch.to_string().contains("secret"));

    // 4. Exceeding MAX_BATCH_SELECTORS (9 selectors) is rejected.
    let too_many = svc.help_with_grant(
        &g_user,
        "topic0,topic1,topic2,topic3,topic4,topic5,topic6,topic7,topic0",
    );
    assert_eq!(too_many["error"]["code"], "invalid_help");
}

#[test]
fn round1_review_security_boundaries_durable_restart_disclosure_and_raw_stdio() {
    use blitz_server::FileReceiptStore;
    use std::io::Cursor;

    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"items": [], "count": 0}),
        rows: 0,
        bytes_read: 22,
    })));
    let g_full = grant("1", &["tenant:A", "extra:scope"]);
    let g_narrow = grant("2", &["extra:scope"]); // narrowed: lost tenant:A, retains unrelated scope

    // 1. NonDurableReceiptStore rejected by default unless opted into ephemeral mode.
    let non_durable_err = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        Arc::new(g_full.clone()),
    )
    .with_action_executor(Arc::new(RecordingExecutor::new(false)))
    .with_receipt_store(Arc::new(MemoryReceiptStore::new()))
    .try_build()
    .err()
    .unwrap();
    assert_eq!(non_durable_err, ConfigError::NonDurableReceiptStore);

    // 2. MissingReceiptRoute rejected when writes have a receipt store but receipt is disabled.
    let tmp_dir = std::env::temp_dir().join(format!("blitz-restart-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    // Group/world-accessible directory must be rejected (High #6).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(&tmp_dir).unwrap();
        std::fs::set_permissions(&tmp_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bad_dir_err = FileReceiptStore::open(tmp_dir.join("receipts.json")).unwrap_err();
        assert_eq!(bad_dir_err.code, "backend_error");
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
    let store_path = tmp_dir.join("receipts.json");
    // FileReceiptStore creates a private 0700 directory and 0600 files automatically.
    let durable = Arc::new(FileReceiptStore::open(&store_path).unwrap());
    // Concurrent second open on the same path must fail (exclusive lock, High #2).
    assert!(FileReceiptStore::open(&store_path).is_err());

    let missing_rcpt = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        Arc::new(g_full.clone()),
    )
    .with_action_executor(Arc::new(RecordingExecutor::new(false)))
    .with_receipt_store(durable.clone())
    .with_receipt(false)
    .try_build()
    .err()
    .unwrap();
    assert_eq!(missing_rcpt, ConfigError::MissingReceiptRoute);

    // 3. Durable FileReceiptStore survives service restart without re-executing side effect,
    //    AND blocks narrowed-grant receipt polling and replay disclosure.
    let exec1 = Arc::new(RecordingExecutor::new(false));
    let svc1 = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        Arc::new(g_full.clone()),
    )
    .with_action_executor(exec1.clone())
    .with_receipt_store(durable)
    .build();

    let mut wargs = Map::new();
    wargs.insert("key".into(), json!("restart-k"));
    wargs.insert("operation".into(), json!("op-restart-1"));
    let first = svc1
        .call_tool_with_grant(&g_full, "items_write", &wargs, None)
        .unwrap();
    assert_eq!(first["outcome"], "done");
    assert_eq!(exec1.calls.load(Ordering::SeqCst), 1);

    // Narrowed grant (still non-empty!) CANNOT poll the previously committed receipt value.
    let mut rargs = Map::new();
    rargs.insert("operation".into(), json!("op-restart-1"));
    rargs.insert("domain".into(), json!("items"));
    let polled_narrow = svc1.receipt_with_grant(&g_narrow, &rargs);
    assert_eq!(polled_narrow["error"]["code"], "permission_denied");
    assert!(!polled_narrow.to_string().contains("restart-k"));

    // Original grant CAN poll the committed receipt.
    let polled_full = svc1.receipt_with_grant(&g_full, &rargs);
    assert_eq!(polled_full["status"], "committed");

    // Verify receipt file on disk is strictly owner-only (0600).
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = std::fs::metadata(&store_path).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Simulate process restart: drop svc1 (releasing exclusive lock) before reopening.
    drop(svc1);
    let reopened = Arc::new(FileReceiptStore::open(&store_path).unwrap());
    let exec2 = Arc::new(RecordingExecutor::new(false));
    let svc2 = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        Arc::new(g_full.clone()),
    )
    .with_action_executor(exec2.clone())
    .with_receipt_store(reopened)
    .with_receipt_authorizer(Arc::new(|g, _, _| {
        if g.scopes.iter().any(|s| s == "tenant:A") {
            Ok(())
        } else {
            Err(Refusal::PermissionDenied)
        }
    }))
    .build();

    // Replay after restart returns stored committed value WITHOUT invoking exec2!
    let replayed = svc2
        .call_tool_with_grant(&g_full, "items_write", &wargs, None)
        .unwrap();
    assert_eq!(replayed["outcome"], "done");
    assert_eq!(replayed["value"]["written"], "restart-k");
    assert_eq!(exec2.calls.load(Ordering::SeqCst), 0);

    // 4. Raw-byte stdio transport rejects duplicate keys & -0 before JSON decoding!
    let raw_in = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"items_list","arguments":{"limit":1,"limit":2}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"items_list","arguments":{"limit":-0}}}"#,
        "\n"
    );
    let mut raw_out = Vec::new();
    svc2.serve_stdio_reader_writer(Cursor::new(raw_in.as_bytes()), &mut raw_out, None)
        .unwrap();
    let out_lines: Vec<Value> = String::from_utf8(raw_out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(out_lines.len(), 2);
    assert_eq!(out_lines[0]["error"]["data"]["code"], "duplicate_key");
    assert_eq!(
        out_lines[1]["result"]["structuredContent"]["error"]["code"],
        "negative_zero"
    );

    // 5. Manifest rejects staged:true + requires_confirmation:true.
    let bad_staged = blitz_manifest::parse(
        json!({
            "manifest_version": "1",
            "server": {"name": "bad", "revision": "1"},
            "operations": [{
                "name": "ops.confirm_staged",
                "kind": "action",
                "summary": "Invalid combination.",
                "input": {"type": "object", "properties": {}, "additionalProperties": false},
                "output": {"type": "object", "properties": {}, "additionalProperties": false},
                "numeric": {},
                "scope": {"resource": "ops"},
                "budgets": {"max_rows": 1, "max_bytes": 256, "timeout_ms": 1000},
                "action": {"guarantee": "none", "staged": true, "requires_confirmation": true}
            }]
        })
        .to_string()
        .as_bytes(),
    );
    assert!(bad_staged.is_err());

    // 6. Direct read honors cancellation flag & zero RunLimits.calls.
    let cancel = AtomicBool::new(true);
    let cancelled = svc2
        .call_tool_with_grant(&g_full, "items_list", &Map::new(), Some(&cancel))
        .unwrap();
    assert_eq!(cancelled["error"]["code"], "deadline_exceeded");

    let zero_svc = BlitzService::direct_builder(
        direct_manifest(),
        handler,
        RunLimits {
            calls: 0,
            ..RunLimits::default()
        },
        Arc::new(g_full.clone()),
    )
    .build();
    let zero_res = zero_svc
        .call_tool_with_grant(&g_full, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(zero_res["error"]["code"], "budget_exhausted");

    drop(svc2);
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn round2_review_target_revocation_framing_unknown_norm_and_composed_schemas() {
    use std::io::Cursor;

    // 1. Target-level revocation while session keeps identical coarse grant scopes
    //    blocks BOTH receipt polling AND single-action replay (High #1).
    struct RevocableTargetExecutor {
        allowed_target: Mutex<String>,
        calls: AtomicUsize,
    }
    impl ActionExecutor for RevocableTargetExecutor {
        fn authorize(
            &self,
            _action: &str,
            input: &Canon,
            grant: &Grant,
            _deadline: Instant,
        ) -> Result<Scope, Refusal> {
            let key = to_json(input)["key"].as_str().unwrap_or("").to_owned();
            if *self.allowed_target.lock().unwrap() == key && !grant.scopes.is_empty() {
                Ok(Scope {
                    scopes: grant.scopes.clone(),
                })
            } else {
                Err(Refusal::PermissionDenied)
            }
        }
        fn execute(
            &self,
            _action: &str,
            input: &Canon,
            _operation: Option<&OperationId>,
            _grant: &Grant,
            _deadline: Instant,
        ) -> ExecuteOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            ExecuteOutcome::Done {
                value: json!({"secret_written": to_json(input)["key"]}),
                receipt: None,
            }
        }
    }

    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"items": [], "count": 0}),
        rows: 0,
        bytes_read: 22,
    })));
    let exec = Arc::new(RevocableTargetExecutor {
        allowed_target: Mutex::new("target-1".into()),
        calls: AtomicUsize::new(0),
    });
    let g = grant("1", &["tenant:A"]);
    let svc = BlitzService::direct_builder(
        direct_manifest(),
        handler.clone(),
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(exec.clone())
    .with_receipt_store(Arc::new(MemoryReceiptStore::new()))
    .with_allow_ephemeral_receipts(true)
    .build();

    let mut wargs = Map::new();
    wargs.insert("key".into(), json!("target-1"));
    wargs.insert("operation".into(), json!("op-target-rev-1"));
    let first = svc
        .call_tool_with_grant(&g, "items_write", &wargs, None)
        .unwrap();
    assert_eq!(first["outcome"], "done");
    assert_eq!(exec.calls.load(Ordering::SeqCst), 1);

    // Revoke target-1 while session keeps the EXACT SAME coarse grant `tenant:A`!
    *exec.allowed_target.lock().unwrap() = "target-2".into();

    let mut rargs = Map::new();
    rargs.insert("operation".into(), json!("op-target-rev-1"));
    rargs.insert("domain".into(), json!("items"));
    let polled = svc.receipt_with_grant(&g, &rargs);
    assert_eq!(polled["error"]["code"], "permission_denied");
    assert!(!polled.to_string().contains("secret_written"));

    let replayed = svc
        .call_tool_with_grant(&g, "items_write", &wargs, None)
        .unwrap();
    assert_eq!(replayed["outcome"], "rejected");
    assert_eq!(replayed["error"]["code"], "permission_denied");
    assert_eq!(exec.calls.load(Ordering::SeqCst), 1);

    // 2. Oversized stdio frames (exact 1 MiB + 1 with newline AND >> 1 MiB) return
    //    `too_large` AND preserve the immediately following valid request (High #7).
    let exact_oversized = format!("{}\n", "x".repeat((1 << 20) + 1));
    let huge_oversized = format!("{}\n", "y".repeat((1 << 20) + 8192));
    let valid_req = r#"{"jsonrpc":"2.0","id":77,"method":"tools/list","params":{}}"#;
    let combined = format!("{exact_oversized}{valid_req}\n{huge_oversized}{valid_req}\n");
    let mut out = Vec::new();
    svc.serve_stdio_reader_writer(Cursor::new(combined.as_bytes()), &mut out, None)
        .unwrap();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["error"]["data"]["code"], "too_large");
    assert_eq!(lines[1]["id"], 77);
    assert!(lines[1]["result"]["tools"].is_array());
    assert_eq!(lines[2]["error"]["data"]["code"], "too_large");
    assert_eq!(lines[3]["id"], 77);
    assert!(lines[3]["result"]["tools"].is_array());

    // 3. Unknown write outcome without a receipt store is normalized to canonical
    //    non-retryable `outcome_unknown` with caller operation & domain (Medium #11).
    struct BogusUnknownExecutor;
    impl ActionExecutor for BogusUnknownExecutor {
        fn authorize(&self, _: &str, _: &Canon, g: &Grant, _: Instant) -> Result<Scope, Refusal> {
            Ok(Scope {
                scopes: g.scopes.clone(),
            })
        }
        fn execute(
            &self,
            _: &str,
            _: &Canon,
            _: Option<&OperationId>,
            _: &Grant,
            _: Instant,
        ) -> ExecuteOutcome {
            ExecuteOutcome::Unknown {
                operation: Some("spoofed-op".into()),
                domain: Some("spoofed-domain".into()),
                error: blitz_server::WriteError::retryable("custom_bogus", "retry me"),
            }
        }
    }
    let no_store_manifest = blitz_manifest::parse(
        json!({
            "manifest_version": "1",
            "server": {"name": "nostore", "revision": "1"},
            "operations": [{
                "name": "items.ping_write",
                "kind": "action",
                "summary": "Non-idempotent write without receipt store.",
                "input": {
                    "type": "object",
                    "properties": {"key": {"type": "string"}},
                    "required": ["key"],
                    "additionalProperties": false
                },
                "output": {"type": "object", "properties": {}, "additionalProperties": false},
                "numeric": {},
                "scope": {"resource": "items"},
                "budgets": {"max_rows": 1, "max_bytes": 512, "timeout_ms": 1000},
                "action": {"guarantee": "none", "domain": "items"},
                "direct_tool": {"name": "items_ping_write", "description": "Write without store."}
            }]
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let no_store_svc = BlitzService::direct_builder(
        no_store_manifest,
        handler.clone(),
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(Arc::new(BogusUnknownExecutor))
    .build();
    let mut ns_args = Map::new();
    ns_args.insert("key".into(), json!("k1"));
    let unk = no_store_svc
        .call_tool_with_grant(&g, "items_ping_write", &ns_args, None)
        .unwrap();
    assert_eq!(unk["outcome"], "unknown");
    assert!(unk.get("operation").is_none());
    assert_eq!(unk["domain"], "items");
    assert_eq!(unk["error"]["code"], "outcome_unknown");
    assert_eq!(unk["error"]["retryable"], false);
    assert!(
        unk["error"]["hint"]
            .as_str()
            .unwrap_or("")
            .contains("receipt")
    );

    // 4. Composed `oneOf` closed direct-action schema injects `operation` into each branch (Medium #13)
    //    and `synthetic_input_example` never copies adopter `const`/`enum` literals (Medium #17).
    let composed_manifest = blitz_manifest::parse(
        json!({
            "manifest_version": "1",
            "server": {"name": "composed", "revision": "1"},
            "operations": [{
                "name": "acct.update",
                "kind": "action",
                "summary": "Update account.",
                "input": {
                    "type": "object",
                    "oneOf": [
                        {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string"},
                                "tenant": {"type": "string", "const": "acme_prod_tenant"}
                            },
                            "required": ["id", "tenant"],
                            "additionalProperties": false
                        },
                        {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string"},
                                "alias": {"type": "string", "enum": ["internal_vip_tier"]}
                            },
                            "required": ["id", "alias"],
                            "additionalProperties": false
                        }
                    ]
                },
                "output": {"type": "object", "properties": {}, "additionalProperties": false},
                "numeric": {},
                "scope": {"resource": "acct"},
                "budgets": {"max_rows": 1, "max_bytes": 512, "timeout_ms": 1000},
                "action": {"guarantee": "idempotent_by_scoped_id", "id_field": "/input/id", "domain": "acct"},
                "direct_tool": {"name": "acct_update", "description": "Update account."}
            }]
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    assert!(
        blitz_manifest::synthetic_input_example(&composed_manifest.operations[0]).is_none(),
        "must never copy adopter const/enum identifiers into synthetic examples"
    );
    let comp_svc = BlitzService::direct_builder(
        composed_manifest,
        handler,
        RunLimits::default(),
        Arc::new(g.clone()),
    )
    .with_action_executor(Arc::new(BogusUnknownExecutor))
    .build();
    let tools = comp_svc.tools_json_for_grant(&g);
    let update_tool = tools.iter().find(|t| t["name"] == "acct_update").unwrap();
    let branches = update_tool["inputSchema"]["oneOf"].as_array().unwrap();
    for b in branches {
        assert!(b["properties"]["operation"].is_object());
        assert!(
            b["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "operation")
        );
    }
}

#[cfg(feature = "rmcp")]
#[tokio::test]
async fn round2_rmcp_strict_transport_enforces_raw_byte_ingress_before_decode() {
    use blitz_server::BlitzServer;
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};

    let handler = Arc::new(ConfigurableHandler::new(ReadBehavior::Ok(Output {
        value: json!({"items": [], "count": 0}),
        rows: 0,
        bytes_read: 22,
    })));
    let g = grant("1", &["tenant:A"]);
    let svc = BlitzService::direct_builder(
        direct_manifest(),
        handler,
        RunLimits::default(),
        Arc::new(g),
    )
    .build();
    let server = BlitzServer::from_service(svc);

    let (mut client_write, server_read) = tokio::io::duplex(2 << 20);
    let (server_write, client_read) = tokio::io::duplex(2 << 20);
    let server_task = tokio::spawn(async move {
        let running = server
            .serve_strict_io(server_read, server_write)
            .await
            .unwrap();
        let _ = running.waiting().await;
    });

    let mut lines = BufReader::new(client_read).lines();

    // Initialize rmcp handshake.
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
    client_write
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    client_write.flush().await.unwrap();
    let init_reply: Value =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(init_reply["id"], 1);
    assert!(init_reply["result"]["capabilities"].is_object());

    client_write
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await
        .unwrap();
    client_write.flush().await.unwrap();

    // 1. Duplicate key rejected BEFORE rmcp/serde_json decode!
    let dup = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"items_list","arguments":{"limit":1,"limit":2}}}"#;
    client_write
        .write_all(format!("{dup}\n").as_bytes())
        .await
        .unwrap();
    client_write.flush().await.unwrap();
    let dup_reply: Value =
        serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(dup_reply["error"]["data"]["code"], "duplicate_key");

    // 2. Negative zero preserved via raw_calls and rejected by strict ingress!
    let neg_zero = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"items_list","arguments":{"limit":-0}}}"#;
    client_write
        .write_all(format!("{neg_zero}\n").as_bytes())
        .await
        .unwrap();
    client_write.flush().await.unwrap();
    let nz_reply: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(nz_reply["id"], 3);
    assert_eq!(
        nz_reply["result"]["structuredContent"]["error"]["code"],
        "negative_zero"
    );

    // 3. Valid call after strict rejections still succeeds cleanly!
    let ok_call = r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"items_list","arguments":{"limit":5}}}"#;
    client_write
        .write_all(format!("{ok_call}\n").as_bytes())
        .await
        .unwrap();
    client_write.flush().await.unwrap();
    let ok_reply: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(ok_reply["id"], 4);
    assert_eq!(ok_reply["result"]["isError"], false);

    drop(client_write);
    server_task.await.unwrap();
}

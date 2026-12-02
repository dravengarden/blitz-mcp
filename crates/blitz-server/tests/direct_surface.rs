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
            _ => ExecuteOutcome::Rejected {
                error: WriteError::non_retryable("not_found", "unknown action"),
                receipt: None,
            },
        }
    }
}

struct BareDefaultConfirmExecutor(AtomicUsize);

impl ActionExecutor for BareDefaultConfirmExecutor {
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
    assert_eq!(write_tool["annotations"]["idempotentHint"], true);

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

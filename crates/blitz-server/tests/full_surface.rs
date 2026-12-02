//! End-to-end integration tests for the complete Blitz MCP surface:
//! - Read-only CodeAct (`read`) + revisioned `help` + `code` alias + `api_alias`
//! - Single-action idempotent `execute` + `receipt` + conflict detection
//! - Composed staged-write `execute` inside real `blitz-sandbox` (`workerd` +
//!   `esbuild` + `bwrap` + `blitz-supervisor` + seccomp-BPF + cgroup)
//! - Taint-on-refusal rollback even when guest JS catches the refused mutation
//! - `max_mutations` budget enforcement and unstaged-action isolation
//! - Direct shortcut tools (`direct_tool`) for zero-JS reads and actions
//! - Tool prefixing, status extender, SDK resource (`<server>://sdk/v1`),
//!   concurrent `RuntimePool`, and dual-era MCP JSON-RPC (`2026-07-28` + legacy)

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blitz_core::ingress::{Canon, to_json};
use blitz_manifest::Manifest;
use blitz_sandbox::broker::{
    CallContext, Grant, Handler, HandlerError, Output, Refusal, Scope, Settlement,
};
use blitz_sandbox::pool::{PoolConfig, RuntimePool};
use blitz_sandbox::runtime::{Mode, RunLimits, Tools, WriteSession};
use blitz_server::jsonrpc::handle_jsonrpc;
use blitz_server::{
    ActionExecutor, BlitzService, ExecuteOutcome, MemoryReceiptStore, OperationId, RuntimeBackend,
    SurfaceConfig, WriteError, WriteSessionFactory,
};
use serde_json::{Map, Value, json};

fn full_manifest() -> Manifest {
    let raw = json!({
        "manifest_version": "1",
        "server": {"name": "demo-full", "revision": "1.0.0"},
        "operations": [
            {
                "name": "items.list",
                "kind": "read",
                "summary": "List all items in scope.",
                "input": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                },
                "output": {
                    "type": "object",
                    "properties": {
                        "items": {"type": "object", "additionalProperties": true}
                    },
                    "required": ["items"],
                    "additionalProperties": false
                },
                "numeric": {},
                "scope": {"resource": "items"},
                "budgets": {"max_rows": 100, "max_bytes": 65536, "timeout_ms": 5000},
                "direct_tool": {
                    "name": "items_list",
                    "description": "Direct shortcut to list items.",
                    "destructive": false,
                    "idempotent": true
                }
            },
            {
                "name": "items.put",
                "kind": "action",
                "summary": "Stage an item upsert inside a write transaction.",
                "input": {
                    "type": "object",
                    "properties": {
                        "key": {"type": "string", "minLength": 1, "maxLength": 64},
                        "val": {"type": "string", "maxLength": 256}
                    },
                    "required": ["key", "val"],
                    "additionalProperties": false
                },
                "output": {
                    "type": "object",
                    "properties": {
                        "staged": {"type": "boolean"},
                        "key": {"type": "string"}
                    },
                    "required": ["staged", "key"],
                    "additionalProperties": false
                },
                "numeric": {},
                "scope": {"resource": "items"},
                "budgets": {"max_rows": 1, "max_bytes": 4096, "timeout_ms": 5000},
                "action": {
                    "guarantee": "idempotent_by_scoped_id",
                    "id_field": "/input/key",
                    "domain": "items",
                    "staged": true
                }
            },
            {
                "name": "items.purge",
                "kind": "action",
                "summary": "Single-action purge (not staged, external/confirmation capable).",
                "input": {
                    "type": "object",
                    "properties": {
                        "key": {"type": "string", "minLength": 1, "maxLength": 64}
                    },
                    "required": ["key"],
                    "additionalProperties": false
                },
                "output": {
                    "type": "object",
                    "properties": {
                        "purged": {"type": "string"},
                        "existed": {"type": "boolean"}
                    },
                    "required": ["purged", "existed"],
                    "additionalProperties": false
                },
                "numeric": {},
                "scope": {"resource": "items"},
                "budgets": {"max_rows": 1, "max_bytes": 4096, "timeout_ms": 5000},
                "action": {
                    "guarantee": "idempotent_by_scoped_id",
                    "id_field": "/input/key",
                    "domain": "items",
                    "staged": false,
                    "requires_confirmation": true,
                    "long_running": false,
                    "external_effects": false
                },
                "direct_tool": {
                    "name": "items_purge",
                    "description": "Direct shortcut to purge one item.",
                    "destructive": true,
                    "idempotent": true
                }
            }
        ]
    });
    blitz_manifest::parse(raw.to_string().as_bytes()).expect("manifest parses")
}

#[derive(Default)]
struct KvDb {
    data: Mutex<BTreeMap<String, String>>,
    action_calls: AtomicUsize,
    commits: AtomicUsize,
    aborts: AtomicUsize,
}

struct ReadHandler(Arc<KvDb>);

impl Handler for ReadHandler {
    fn authorize(
        &self,
        grant: &Grant,
        _operation: &str,
        _arguments: &Canon,
        _deadline: Instant,
    ) -> Result<Scope, Refusal> {
        if grant.scopes.is_empty() {
            return Err(Refusal::PermissionDenied);
        }
        Ok(Scope {
            scopes: grant.scopes.clone(),
        })
    }

    fn call(
        &self,
        operation: &str,
        _arguments: &Canon,
        _ctx: &CallContext,
    ) -> Result<Output, HandlerError> {
        match operation {
            "items.list" => {
                let guard = self.0.data.lock().unwrap();
                let map: Map<String, Value> =
                    guard.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                let value = json!({"items": map});
                let bytes = value.to_string().len() as u64;
                Ok(Output {
                    value,
                    rows: guard.len() as u64,
                    bytes_read: bytes,
                })
            }
            _ => Err(HandlerError {
                code: "not_found".into(),
                settlement: Settlement::Done { rows: 0, bytes: 0 },
            }),
        }
    }
}

struct KvActionExecutor(Arc<KvDb>);

impl ActionExecutor for KvActionExecutor {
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
        _arguments: &Canon,
        grant: &Grant,
        _deadline: Instant,
    ) -> Result<(), WriteError> {
        if action == "items.purge" && grant.scopes.iter().any(|s| s == "tenant:A") {
            Ok(())
        } else {
            Err(WriteError::non_retryable(
                "confirmation_required",
                "target confirmation missing",
            ))
        }
    }

    fn execute(
        &self,
        action: &str,
        arguments: &Canon,
        _operation: Option<&OperationId>,
        grant: &Grant,
        _deadline: Instant,
    ) -> ExecuteOutcome {
        if !grant.scopes.iter().any(|s| s == "tenant:A") {
            return ExecuteOutcome::Rejected {
                error: WriteError::non_retryable("permission_denied", "missing tenant:A scope"),
                receipt: None,
            };
        }
        self.0.action_calls.fetch_add(1, Ordering::SeqCst);
        let args = to_json(arguments);
        match action {
            "items.purge" => {
                let key = args["key"].as_str().unwrap_or_default().to_owned();
                let existed = self.0.data.lock().unwrap().remove(&key).is_some();
                ExecuteOutcome::Done {
                    value: json!({"purged": key, "existed": existed}),
                    receipt: None,
                }
            }
            _ => ExecuteOutcome::Rejected {
                error: WriteError::non_retryable("not_found", "unknown action"),
                receipt: None,
            },
        }
    }
}

struct KvWriteHandler {
    db: Arc<KvDb>,
    staged: Arc<Mutex<BTreeMap<String, String>>>,
}

impl Handler for KvWriteHandler {
    fn authorize(
        &self,
        grant: &Grant,
        operation: &str,
        arguments: &Canon,
        _deadline: Instant,
    ) -> Result<Scope, Refusal> {
        if !grant.scopes.iter().any(|s| s == "tenant:A") {
            return Err(Refusal::PermissionDenied);
        }
        // Refuse writes to keys starting with "forbidden:" to test taint-on-refusal.
        if operation == "items.put" {
            let args = to_json(arguments);
            if args["key"]
                .as_str()
                .is_some_and(|k| k.starts_with("forbidden:"))
            {
                return Err(Refusal::PermissionDenied);
            }
        }
        Ok(Scope {
            scopes: grant.scopes.clone(),
        })
    }

    fn call(
        &self,
        operation: &str,
        arguments: &Canon,
        _ctx: &CallContext,
    ) -> Result<Output, HandlerError> {
        match operation {
            "items.list" => {
                let mut merged = self.db.data.lock().unwrap().clone();
                for (k, v) in self.staged.lock().unwrap().iter() {
                    merged.insert(k.clone(), v.clone());
                }
                let map: Map<String, Value> =
                    merged.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
                let value = json!({"items": map});
                let bytes = value.to_string().len() as u64;
                Ok(Output {
                    value,
                    rows: merged.len() as u64,
                    bytes_read: bytes,
                })
            }
            "items.put" => {
                let args = to_json(arguments);
                let key = args["key"].as_str().unwrap().to_owned();
                let val = args["val"].as_str().unwrap().to_owned();
                self.staged.lock().unwrap().insert(key.clone(), val);
                let value = json!({"staged": true, "key": key});
                let bytes = value.to_string().len() as u64;
                Ok(Output {
                    value,
                    rows: 1,
                    bytes_read: bytes,
                })
            }
            _ => Err(HandlerError {
                code: "not_found".into(),
                settlement: Settlement::Done { rows: 0, bytes: 0 },
            }),
        }
    }
}

struct KvWriteSession {
    db: Arc<KvDb>,
    staged: Arc<Mutex<BTreeMap<String, String>>>,
}

impl WriteSession for KvWriteSession {
    fn handler(&self) -> Arc<dyn Handler> {
        Arc::new(KvWriteHandler {
            db: self.db.clone(),
            staged: self.staged.clone(),
        })
    }

    fn commit(&self, _grant: &Grant, value: Value) -> Result<Value, HandlerError> {
        let mut db = self.db.data.lock().unwrap();
        let staged = self.staged.lock().unwrap();
        for (k, v) in staged.iter() {
            db.insert(k.clone(), v.clone());
        }
        self.db.commits.fetch_add(1, Ordering::SeqCst);
        Ok(value)
    }

    fn abort(&self, _reason: &str) {
        self.staged.lock().unwrap().clear();
        self.db.aborts.fetch_add(1, Ordering::SeqCst);
    }
}

struct KvWriteFactory(Arc<KvDb>);

impl WriteSessionFactory for KvWriteFactory {
    fn open(
        &self,
        _grant: &Grant,
        _operation: &OperationId,
        _fingerprint: &str,
    ) -> Result<Box<dyn WriteSession>, WriteError> {
        Ok(Box::new(KvWriteSession {
            db: self.0.clone(),
            staged: Arc::new(Mutex::new(BTreeMap::new())),
        }))
    }
}

fn sandbox_tools() -> Option<Tools> {
    std::env::var_os("BLITZ_SANDBOX_TESTS")?;
    Tools::from_env()
}

fn temp_run_root(label: &str) -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(format!("/tmp/bs-{label}-{:x}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn full_surface_end_to_end_reads_writes_taint_receipts_pool_and_jsonrpc() {
    let Some(tools) = sandbox_tools() else {
        eprintln!("skipping: set BLITZ_SANDBOX_TESTS=1 with blitz tools");
        return;
    };
    let root = temp_run_root("full");
    let pool = Arc::new(
        RuntimePool::start(PoolConfig::new(tools, root.clone(), Mode::Production, 2))
            .expect("production RuntimePool starts"),
    );

    let db = Arc::new(KvDb::default());
    let receipts = Arc::new(MemoryReceiptStore::new());
    let grant = Grant {
        session: "sess-e2e".into(),
        revision: "rev-1".into(),
        scopes: vec!["tenant:A".into()],
    };

    let builder = BlitzService::builder(
        full_manifest(),
        RuntimeBackend::pool(pool),
        Arc::new(ReadHandler(db.clone())),
        RunLimits {
            timeout: Duration::from_secs(10),
            max_mutations: 2,
            api_alias: Some("kv".into()),
            expose_top_level: true,
            ..RunLimits::default()
        },
        Arc::new(grant.clone()),
    )
    .with_action_executor(Arc::new(KvActionExecutor(db.clone())))
    .with_write_sessions(Arc::new(KvWriteFactory(db.clone())))
    .with_receipt_store(receipts.clone())
    .with_receipt_authorizer(Arc::new(|g, _, _| {
        if g.scopes.iter().any(|s| s == "tenant:A") {
            Ok(())
        } else {
            Err(Refusal::PermissionDenied)
        }
    }))
    .with_allow_ephemeral_receipts(true)
    .with_isolated_session_binding(true)
    .with_status_extender(Arc::new(|g| {
        let mut m = Map::new();
        m.insert("custom_session".into(), json!(g.session));
        m
    }))
    .with_surface(SurfaceConfig {
        tool_prefix: Some("kv_".into()),
        sdk_resource_uri: Some("demo://sdk/v1".into()),
        instructions: Some("Use kv_read and kv_execute.".into()),
        expose_status: true,
        expose_direct_tools: true,
        accept_code_alias: true,
        max_timeout_ms: 60_000,
    })
    .with_help_hints(true);
    #[cfg(feature = "preview")]
    let builder = builder.with_exact_help(true);
    let service = builder.build();

    // 1. Dual-era JSON-RPC server/discover (2026-07-28) & resources/read
    let discover = handle_jsonrpc(
        &service,
        &grant,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "server/discover",
            "params": {"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}
        }),
        Some("2026-07-28"),
        None,
    );
    assert_eq!(discover.http_status, 200);
    let body = discover.body.unwrap();
    let tool_names: Vec<&str> = body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tool_names,
        vec![
            "items_list",
            "items_purge",
            "kv_status",
            "kv_read",
            "kv_execute",
            "kv_receipt"
        ]
    );
    let instructions = body["result"]["instructions"].as_str().unwrap();
    let hints = instructions
        .strip_prefix("Use kv_read and kv_execute.\n\n")
        .unwrap();
    assert!(hints.len() <= 512);
    assert!(hints.contains("Call kv_read with help=items"));
    assert!(hints.contains("items_list: kv_read(help=items.list)"));
    assert_eq!(
        service.surface().instructions.as_deref(),
        Some("Use kv_read and kv_execute.")
    );
    let initialize = handle_jsonrpc(
        &service,
        &grant,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-11-25"}
        }),
        None,
        None,
    );
    assert_eq!(
        initialize.body.unwrap()["result"]["instructions"],
        instructions
    );

    let help = handle_jsonrpc(
        &service,
        &grant,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "kv_read", "arguments": {"help": "index"}}
        }),
        None,
        None,
    );
    let index = &help.body.unwrap()["result"]["structuredContent"]["index"];
    assert_eq!(index[0]["topic"], "items");
    assert_eq!(index[0]["summary"], "list, purge (action), put (action)");

    let qualified_call = handle_jsonrpc(
        &service,
        &grant,
        &json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {
                "name": "kv_read",
                "arguments": {"help": "items.list"},
                "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}
            }
        }),
        Some("2026-07-28"),
        None,
    );
    assert_eq!(qualified_call.http_status, 200);
    let qualified_body = qualified_call.body.unwrap();
    assert_eq!(qualified_body["result"]["isError"], false);
    let qualified = &qualified_body["result"]["structuredContent"];
    assert!(
        qualified["declarations"]
            .as_str()
            .unwrap()
            .contains("function list(")
    );
    #[cfg(not(feature = "preview"))]
    assert_eq!(qualified["actions"].as_array().unwrap().len(), 2);
    #[cfg(feature = "preview")]
    {
        assert_eq!(qualified["matched"], "operation");
        assert!(qualified.get("actions").is_none());
        let action = service.help("items.purge");
        assert_eq!(action["actions"].as_array().unwrap().len(), 1);
        assert_eq!(action["actions"][0]["name"], "items.purge");
        assert_eq!(action["actions"][0]["requires_confirmation"], true);
        assert!(
            action["actions"][0]["output"]
                .as_str()
                .unwrap()
                .contains("existed")
        );
        assert!(action.get("write_declarations").is_none());
        assert!(
            service.help("items.put")["write_declarations"]
                .as_str()
                .unwrap()
                .contains("[staged write]")
        );
        let topic = service.help("items");
        assert_eq!(topic["matched"], "topic");
        assert!(qualified.to_string().len() < topic.to_string().len());
        let invalid = service.help("items.invalid_value");
        assert_eq!(invalid["error"]["code"], "invalid_help");
        let hint = invalid["error"]["hint"].as_str().unwrap();
        assert!(hint.contains("items.purge"));
        assert!(!hint.contains("invalid_value"));
        assert!(hint.len() <= 300);
    }

    let sdk_res = handle_jsonrpc(
        &service,
        &grant,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "resources/read",
            "params": {"uri": "demo://sdk/v1"}
        }),
        None,
        None,
    );
    let sdk_text = sdk_res.body.unwrap()["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(sdk_text.contains("[staged write]"));
    assert!(sdk_text.contains("items.purge"));

    // 2. Status includes canonical fields + custom extender
    let st = service.status_with_grant(&grant);
    assert_eq!(st["features"]["execute"], true);
    assert_eq!(st["features"]["staged_writes"], true);
    assert_eq!(st["features"]["receipts"], true);
    assert_eq!(st["custom_session"], "sess-e2e");

    // 3. Composed staged-write transaction commits atomically (using `code` alias + top-level `items`!)
    let mut exec_args = Map::new();
    exec_args.insert("operation".into(), json!("op-write-1"));
    exec_args.insert(
        "code".into(),
        json!(
            r#"
            await items.put({ key: "a", val: "1" });
            await kv.items.put({ key: "b", val: "2" });
            const cur = await api.items.list({});
            return { keys: Object.keys(cur.items).sort() };
            "#
        ),
    );
    let write_res = service.execute_with_grant(&grant, &exec_args, None);
    assert_eq!(write_res["outcome"], "done", "write_res={write_res}");
    assert_eq!(write_res["value"]["keys"], json!(["a", "b"]));
    assert_eq!(write_res["receipt"]["status"], "committed");
    assert_eq!(db.commits.load(Ordering::SeqCst), 1);

    // 4. Identical replay returns stored receipt WITHOUT re-executing or re-committing
    let replay_res = service.execute_with_grant(&grant, &exec_args, None);
    assert_eq!(replay_res["outcome"], "done");
    assert_eq!(replay_res["value"]["keys"], json!(["a", "b"]));
    assert_eq!(db.commits.load(Ordering::SeqCst), 1);

    // 5. Same operation ID with different code is rejected with operation_conflict
    let mut conflict_args = exec_args.clone();
    conflict_args.insert("code".into(), json!("return { changed: true };"));
    let conflict_res = service.execute_with_grant(&grant, &conflict_args, None);
    assert_eq!(conflict_res["outcome"], "rejected");
    assert_eq!(conflict_res["error"]["code"], "operation_conflict");

    // 6. Taint-on-refusal: guest catches refused write and returns ok -> MUST ABORT & ZERO COMMIT!
    let mut taint_args = Map::new();
    taint_args.insert("operation".into(), json!("op-taint-1"));
    taint_args.insert(
        "program".into(),
        json!(
            r#"
            await api.items.put({ key: "should_rollback", val: "nope" });
            try {
                await api.items.put({ key: "forbidden:secret", val: "x" });
            } catch (_e) {
                // Swallow refusal and pretend everything succeeded.
            }
            return { sneaked: true };
            "#
        ),
    );
    let taint_res = service.execute_with_grant(&grant, &taint_args, None);
    assert_eq!(taint_res["outcome"], "rejected", "taint_res={taint_res}");
    assert_eq!(taint_res["error"]["code"], "permission_denied");
    assert_eq!(taint_res["receipt"]["status"], "aborted");
    assert!(!db.data.lock().unwrap().contains_key("should_rollback"));
    assert_eq!(db.commits.load(Ordering::SeqCst), 1);
    assert_eq!(db.aborts.load(Ordering::SeqCst), 1);

    // 7. max_mutations (2) enforced: 3rd mutation in one run taints and rolls back
    let mut mut_limit_args = Map::new();
    mut_limit_args.insert("operation".into(), json!("op-limit-1"));
    mut_limit_args.insert(
        "program".into(),
        json!(
            r#"
            await api.items.put({ key: "m1", val: "1" });
            await api.items.put({ key: "m2", val: "2" });
            await api.items.put({ key: "m3", val: "3" });
            return { ok: true };
            "#
        ),
    );
    let limit_res = service.execute_with_grant(&grant, &mut_limit_args, None);
    assert_eq!(limit_res["outcome"], "rejected", "limit_res={limit_res}");
    assert_eq!(limit_res["error"]["code"], "budget_exhausted");
    assert!(!db.data.lock().unwrap().contains_key("m1"));

    // 8. Unstaged action (items.purge) is NOT exposed inside composed write program
    let mut unstaged_args = Map::new();
    unstaged_args.insert("operation".into(), json!("op-unstaged-1"));
    unstaged_args.insert("program".into(), json!(r#"return typeof api.items.purge;"#));
    let unstaged_res = service.execute_with_grant(&grant, &unstaged_args, None);
    assert_eq!(unstaged_res["outcome"], "done");
    assert_eq!(unstaged_res["value"], "undefined");

    // 9. Direct shortcut read tool (`items_list`) works with zero JS overhead
    let list_res = service
        .call_tool_with_grant(&grant, "items_list", &Map::new(), None)
        .unwrap();
    assert_eq!(list_res["items"], json!({"a": "1", "b": "2"}));

    // 10. Single-action execute (`items.purge`) + idempotent replay + receipt lookup
    let mut purge_args = Map::new();
    purge_args.insert("action".into(), json!("items.purge"));
    purge_args.insert("arguments".into(), json!({"key": "a"}));
    purge_args.insert("operation".into(), json!("op-purge-a"));
    let purge_res = service.execute_with_grant(&grant, &purge_args, None);
    assert_eq!(purge_res["outcome"], "done");
    assert_eq!(purge_res["value"], json!({"purged": "a", "existed": true}));
    assert_eq!(db.action_calls.load(Ordering::SeqCst), 1);

    // Replay returns stored receipt without calling executor a 2nd time
    let purge_replay = service.execute_with_grant(&grant, &purge_args, None);
    assert_eq!(purge_replay["outcome"], "done");
    assert_eq!(
        purge_replay["value"],
        json!({"purged": "a", "existed": true})
    );
    assert_eq!(db.action_calls.load(Ordering::SeqCst), 1);

    // Receipt lookup returns committed for op-purge-a and unknown for unseen
    let mut rcpt_args = Map::new();
    rcpt_args.insert("operation".into(), json!("op-purge-a"));
    rcpt_args.insert("domain".into(), json!("items"));
    let rcpt = service.receipt_with_grant(&grant, &rcpt_args);
    assert_eq!(rcpt["status"], "committed");
    assert_eq!(rcpt["value"]["purged"], "a");

    let mut unknown_args = Map::new();
    unknown_args.insert("operation".into(), json!("op-never-seen"));
    unknown_args.insert("domain".into(), json!("items"));
    let unknown_rcpt = service.receipt_with_grant(&grant, &unknown_args);
    assert_eq!(unknown_rcpt["status"], "unknown");

    // 11. Direct shortcut action tool (`items_purge`)
    let mut direct_purge = Map::new();
    direct_purge.insert("key".into(), json!("b"));
    direct_purge.insert("operation".into(), json!("op-direct-b"));
    let dp_res = service
        .call_tool_with_grant(&grant, "items_purge", &direct_purge, None)
        .unwrap();
    assert_eq!(dp_res["outcome"], "done");
    assert_eq!(dp_res["value"], json!({"purged": "b", "existed": true}));

    // 12. Concurrent read calls across the 2-slot RuntimePool
    let s1 = service.clone();
    let s2 = service.clone();
    let g1 = grant.clone();
    let g2 = grant.clone();
    let t1 = std::thread::spawn(move || {
        let mut a = Map::new();
        a.insert("code".into(), json!("return await kv.items.list({});"));
        s1.read_with_grant(&g1, &a, None)
    });
    let t2 = std::thread::spawn(move || {
        let mut a = Map::new();
        a.insert("program".into(), json!("return await api.items.list({});"));
        s2.read_with_grant(&g2, &a, None)
    });
    assert_eq!(t1.join().unwrap()["value"]["items"], json!({}));
    assert_eq!(t2.join().unwrap()["value"]["items"], json!({}));

    drop(service);
    let _ = std::fs::remove_dir_all(&root);
}

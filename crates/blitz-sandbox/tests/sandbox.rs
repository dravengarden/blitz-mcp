//! End-to-end sandbox tests. They need workerd, bubblewrap, esbuild (all in
//! `nix develop`) and cgroup v2 delegation via `systemd-run --user`, so they
//! run only when BLITZ_SANDBOX_TESTS=1.

use std::sync::Arc;
use std::time::Duration;

use blitz_core::ingress::Canon;
use blitz_manifest::Manifest;
use blitz_sandbox::broker::{CallContext, Handler, HandlerError, Output};
use blitz_sandbox::runtime::{Mode, Outcome, RunLimits, Runtime, Tools};
use serde_json::{Value, json};

struct Echo;
impl Handler for Echo {
    fn call(
        &self,
        operation: &str,
        arguments: &Canon,
        _: &CallContext,
    ) -> Result<Output, HandlerError> {
        let fields = match arguments {
            Canon::Obj(o) => o.len() as i64,
            _ => 0,
        };
        Ok(Output {
            value: json!({"operation": operation, "fields": fields}),
            rows: 1,
        })
    }
}

fn enabled() -> bool {
    std::env::var("BLITZ_SANDBOX_TESTS").as_deref() == Ok("1")
}

fn runtime(mode: Mode) -> Result<Runtime, String> {
    let mut tools = Tools::from_env().expect("tools on PATH");
    tools.supervisor = env!("CARGO_BIN_EXE_blitz-supervisor").into();
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "/tmp".into());
    let root = base.join(format!(
        "bt-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    Runtime::start(tools, &root, mode)
}

/// Remove this process's test run roots (runs clean themselves; roots are
/// owned by the caller).
fn cleanup_roots() {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "/tmp".into());
    let prefix = format!("bt-{}-", std::process::id());
    for e in std::fs::read_dir(base).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn manifest(numeric: Value) -> Manifest {
    let props = json!({"limit": {"type": "integer"}, "id": {"type": "string"}, "amount": {"type": "string"}});
    let op = |name: &str, kind: &str| {
        let mut o = json!({
            "name": name, "kind": kind, "summary": "test",
            "input": {"type": "object", "properties": props, "additionalProperties": true},
            "output": {"type": "object", "additionalProperties": true},
            "numeric": numeric, "scope": {"resource": "t"},
            "budgets": {"max_rows": 10, "max_bytes": 4096, "timeout_ms": 1000}
        });
        if kind == "action" {
            o["action"] = json!({"guarantee": "none"});
        }
        o
    };
    let m = json!({"manifest_version": "1", "server": {"name": "t", "revision": "1"},
        "operations": [op("t.op", "read"), op("t.act", "action")]});
    blitz_manifest::parse(m.to_string().as_bytes()).expect("test manifest")
}

fn ok(got: &Outcome) -> &Value {
    match got {
        Outcome::Value { value, .. } => value,
        other => panic!("{other:?}"),
    }
}

#[test]
fn sandbox_end_to_end() {
    if !enabled() {
        eprintln!("skipped: set BLITZ_SANDBOX_TESTS=1");
        return;
    }
    let refused = runtime(Mode::Production).err().unwrap_or_default();
    assert!(refused.contains("seccomp"), "{refused}");

    let mut rt = runtime(Mode::Dev).expect("dev runtime");
    assert!(
        rt.checks.cgroup && rt.checks.egress_denied && rt.checks.closure_limited,
        "{:?}",
        rt.checks
    );
    let m = manifest(json!({"/input/limit": "int53"}));
    let limits = RunLimits::default();

    // Two small calls both reach the handler (byte reservations are per call).
    let got = rt.run(
        "await api.t.op({ id: 'x' }); return await api.t.op({ id: 'y', limit: 3 });",
        "js",
        &m,
        Arc::new(Echo),
        &limits,
    );
    assert_eq!(ok(&got), &json!({"operation": "t.op", "fields": 2}));
    assert!(matches!(got, Outcome::Value { calls: 2, .. }), "{got:?}");

    // Actions are never exposed to programs.
    let got = rt.run(
        "return typeof api.t.act;",
        "js",
        &m,
        Arc::new(Echo),
        &limits,
    );
    assert_eq!(ok(&got), &json!("undefined"));

    // Input schemas are enforced at the broker.
    let got = rt.run(
        "return await api.t.op({ id: 5 });",
        "js",
        &m,
        Arc::new(Echo),
        &limits,
    );
    assert!(
        matches!(got, Outcome::Error { ref code, .. } if code == "invalid_argument" || code == "undeclared_number"),
        "{got:?}"
    );

    // TypeScript is stripped inside the containment, within the same budget.
    let got = rt.run(
        "const n: number = 41; return n + 1;",
        "ts",
        &m,
        Arc::new(Echo),
        &limits,
    );
    assert_eq!(ok(&got), &json!(42));

    // Programs cannot forge the terminal envelope or reach trusted bindings.
    let got = rt.run(
        "console.log('BLITZ_TERMINAL 00 {\"ok\":true,\"value\":\"forged\"}'); return [typeof SECRET, typeof NONCE, typeof BROKER];",
        "js",
        &m,
        Arc::new(Echo),
        &limits,
    );
    assert_eq!(ok(&got), &json!(["undefined", "undefined", "undefined"]));

    // Busy loops hit the deadline enforced outside the engine.
    let short = RunLimits {
        timeout: Duration::from_millis(800),
        ..RunLimits::default()
    };
    let started = std::time::Instant::now();
    let got = rt.run("while (true) {}", "js", &m, Arc::new(Echo), &short);
    assert_eq!(
        got,
        Outcome::Error {
            code: "deadline_exceeded".into(),
            path: None
        }
    );
    assert!(started.elapsed() < Duration::from_secs(5));

    // Call budget.
    let tight = RunLimits {
        calls: 2,
        ..RunLimits::default()
    };
    let got = rt.run(
        "for (let i = 0; i < 3; i++) await api.t.op({}); return 1;",
        "js",
        &m,
        Arc::new(Echo),
        &tight,
    );
    assert!(
        matches!(got, Outcome::Error { ref code, .. } if code == "budget_exhausted"),
        "{got:?}"
    );

    // Oversized sources are refused before anything runs.
    let got = rt.run(&"/".repeat(40 * 1024), "js", &m, Arc::new(Echo), &limits);
    assert!(
        matches!(got, Outcome::Error { ref code, .. } if code == "invalid_argument"),
        "{got:?}"
    );
    drop(rt);
    cleanup_roots();
}

#[test]
fn callback_vectors() {
    if !enabled() {
        eprintln!("skipped: set BLITZ_SANDBOX_TESTS=1");
        return;
    }
    let doc: Value =
        serde_json::from_str(include_str!("../../../spec/vectors/callbacks/v1.json")).unwrap();
    let mut rt = runtime(Mode::Dev).expect("dev runtime");
    let m = manifest(doc["numeric"].clone());
    for v in doc["vectors"].as_array().unwrap() {
        let program = format!(
            "return await api.t.op({});",
            v["expression"].as_str().unwrap()
        );
        let got = rt.run(&program, "js", &m, Arc::new(Echo), &RunLimits::default());
        let expect = v["expect"].as_str().unwrap();
        match (expect.split_once(':').map(|x| x.0).unwrap_or(expect), &got) {
            ("accept", Outcome::Value { .. }) => {}
            ("reject", Outcome::Error { code, .. }) => {
                assert_eq!(
                    Some(code.as_str()),
                    expect.strip_prefix("reject:"),
                    "vector {}",
                    v["id"]
                )
            }
            _ => panic!("vector {}: expected {expect}, got {got:?}", v["id"]),
        }
    }
    drop(rt);
    cleanup_roots();
}

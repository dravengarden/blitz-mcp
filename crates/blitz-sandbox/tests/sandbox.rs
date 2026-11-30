//! End-to-end sandbox tests. They need workerd, bubblewrap, esbuild, cgroup v2
//! delegation via `systemd-run --user`, so they run only when
//! BLITZ_SANDBOX_TESTS=1 (inside `nix develop`).

use std::sync::Arc;
use std::time::Duration;

use blitz_core::ingress::Canon;
use blitz_sandbox::broker::Handler;
use blitz_sandbox::runtime::{Mode, Outcome, RunLimits, Runtime, Tools};
use serde_json::{Value, json};

struct Echo;
impl Handler for Echo {
    fn call(&self, operation: &str, arguments: &Canon) -> Result<Value, String> {
        Ok(
            json!({"operation": operation, "fields": match arguments { Canon::Obj(o) => o.len(), _ => 0 }}),
        )
    }
}

fn enabled() -> bool {
    std::env::var("BLITZ_SANDBOX_TESTS").as_deref() == Ok("1")
}

fn runtime(mode: Mode) -> Result<Runtime, String> {
    let mut tools = Tools::from_env().expect("tools on PATH");
    tools.supervisor = env!("CARGO_BIN_EXE_blitz-supervisor").into();
    let root = std::env::temp_dir().join(format!("blitz-test-{}", std::process::id()));
    Runtime::start(tools, &root, mode)
}

fn ops(numeric: Value) -> Value {
    json!({"operations": [{"name": "t.op", "numeric": numeric}]})
}

#[test]
fn sandbox_end_to_end() {
    if !enabled() {
        eprintln!("skipped: set BLITZ_SANDBOX_TESTS=1");
        return;
    }
    // Production mode must fail closed while seccomp is missing.
    let refused = runtime(Mode::Production).err().unwrap_or_default();
    assert!(refused.contains("seccomp"), "{refused}");

    let mut rt = runtime(Mode::Dev).expect("dev runtime");
    assert!(
        rt.checks.cgroup && rt.checks.egress_denied,
        "{:?}",
        rt.checks
    );
    let limits = RunLimits::default();

    // Broker round trip.
    let got = rt.run(
        "const r = await api.t.op({ id: 'x', limit: 3 }); return r;",
        "js",
        &ops(json!({"/input/limit": "int53"})),
        Arc::new(Echo),
        &limits,
    );
    match got {
        Outcome::Value { value, calls, .. } => {
            assert_eq!(value, json!({"operation": "t.op", "fields": 2}));
            assert_eq!(calls, 1);
        }
        other => panic!("{other:?}"),
    }

    // TypeScript is stripped inside the containment.
    let got = rt.run(
        "const n: number = 41; return n + 1;",
        "ts",
        &ops(json!({})),
        Arc::new(Echo),
        &limits,
    );
    assert!(
        matches!(got, Outcome::Value { ref value, .. } if value == &json!(42)),
        "{got:?}"
    );

    // A program cannot forge the result marker.
    let got = rt.run(
        "console.log('BLITZ_RESULT 00 {\"value\":\"forged\"}'); return 'real';",
        "js",
        &ops(json!({})),
        Arc::new(Echo),
        &limits,
    );
    assert!(
        matches!(got, Outcome::Value { ref value, .. } if value == &json!("real")),
        "{got:?}"
    );

    // Busy loops hit the deadline enforced outside the engine.
    let short = RunLimits {
        timeout: Duration::from_millis(800),
        ..RunLimits::default()
    };
    let started = std::time::Instant::now();
    let got = rt.run(
        "while (true) {}",
        "js",
        &ops(json!({})),
        Arc::new(Echo),
        &short,
    );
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
        &ops(json!({})),
        Arc::new(Echo),
        &tight,
    );
    assert!(
        matches!(got, Outcome::Error { ref code, .. } if code == "budget_exhausted"),
        "{got:?}"
    );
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
    let operations = ops(doc["numeric"].clone());
    for v in doc["vectors"].as_array().unwrap() {
        let program = format!(
            "return await api.t.op({});",
            v["expression"].as_str().unwrap()
        );
        let got = rt.run(
            &program,
            "js",
            &operations,
            Arc::new(Echo),
            &RunLimits::default(),
        );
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
}

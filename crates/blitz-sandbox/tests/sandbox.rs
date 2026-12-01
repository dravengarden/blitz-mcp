//! End-to-end sandbox tests. They need workerd, bubblewrap, esbuild (all in
//! `nix develop`), nix-store, and cgroup v2 delegation via
//! `systemd-run --user`, so they run only when BLITZ_SANDBOX_TESTS=1.

use std::os::unix::fs::DirBuilderExt;
use std::sync::Arc;
use std::time::Duration;

use blitz_core::ingress::Canon;
use blitz_manifest::Manifest;
use blitz_sandbox::broker::{CallContext, Grant, Handler, HandlerError, Output};
use blitz_sandbox::runtime::{Format, MAX_LOGS, Mode, Outcome, RunLimits, Runtime, Tools};
use serde_json::{Value, json};

struct Echo;
impl Handler for Echo {
    fn authorize(
        &self,
        grant: &Grant,
        _: &str,
        _: &Canon,
        _: std::time::Instant,
    ) -> Result<blitz_sandbox::broker::Scope, blitz_sandbox::broker::Refusal> {
        Ok(blitz_sandbox::broker::Scope {
            scopes: grant.scopes.clone(),
        })
    }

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
            bytes_read: 0,
        })
    }
}

fn grant() -> Grant {
    Grant {
        session: "test".into(),
        revision: "1".into(),
        scopes: vec!["test".into()],
    }
}

fn enabled() -> bool {
    std::env::var("BLITZ_SANDBOX_TESTS").as_deref() == Ok("1")
}

/// An exclusively created private root owned by one test; removed on drop.
struct Root(std::path::PathBuf);

impl Root {
    fn new() -> Self {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "/tmp".into());
        loop {
            let mut b = [0u8; 6];
            std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").unwrap(), &mut b)
                .unwrap();
            let p = base.join(format!(
                "bt-{}",
                b.iter().map(|x| format!("{x:02x}")).collect::<String>()
            ));
            match std::fs::DirBuilder::new().mode(0o700).create(&p) {
                Ok(()) => return Self(p),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create test root under {}: {e}", base.display()),
            }
        }
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn runtime(mode: Mode, root: &Root) -> Result<Runtime, String> {
    let mut tools = Tools::from_env().expect("tools on PATH");
    tools.supervisor = env!("CARGO_BIN_EXE_blitz-supervisor").into();
    Runtime::start(tools, &root.0, mode)
}

fn manifest(numeric: Value) -> Manifest {
    let mut numeric = numeric;
    numeric["/output/fields"] = json!("int53");
    let props = json!({"limit": {"type": "integer"}, "id": {"type": "string"}, "amount": {"type": "string"}});
    let op = |name: &str, kind: &str| {
        let mut o = json!({
            "name": name, "kind": kind, "summary": "test",
            "input": {"type": "object", "properties": props, "additionalProperties": true},
            "output": {"type": "object", "properties": {"operation": {"type": "string"}, "fields": {"type": "integer"}}, "additionalProperties": false},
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

fn code(got: &Outcome) -> &str {
    match got {
        Outcome::Error { code, .. } => code,
        other => panic!("{other:?}"),
    }
}

#[test]
fn sandbox_end_to_end() {
    if !enabled() {
        eprintln!("skipped: set BLITZ_SANDBOX_TESTS=1");
        return;
    }
    let root = Root::new();
    // Production requires every check: delegated cgroup, denied egress and a
    // seccomp filter observed in force inside the sandbox.
    let mut rt = runtime(Mode::Production, &root).expect("production runtime");
    assert!(
        rt.checks.cgroup
            && rt.checks.seccomp
            && rt.checks.egress == blitz_sandbox::runtime::Egress::Denied,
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
        &grant(),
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
        &grant(),
        &limits,
    );
    assert_eq!(ok(&got), &json!("undefined"));

    // Input schemas are enforced at the broker.
    let got = rt.run(
        "return await api.t.op({ id: 5 });",
        "js",
        &m,
        Arc::new(Echo),
        &grant(),
        &limits,
    );
    assert!(
        ["invalid_argument", "undeclared_number"].contains(&code(&got)),
        "{got:?}"
    );

    // TypeScript is stripped inside the containment, within the same budget.
    let got = rt.run(
        "const n: number = 41; return n + 1;",
        "ts",
        &m,
        Arc::new(Echo),
        &grant(),
        &limits,
    );
    assert_eq!(ok(&got), &json!(42));

    // JavaScript syntax errors are deterministic program errors.
    let got = rt.run("return (;", "js", &m, Arc::new(Echo), &grant(), &limits);
    assert_eq!(code(&got), "program_error");

    // Programs cannot forge the terminal envelope or reach trusted bindings.
    let got = rt.run(
        "console.log('BLITZ_TERMINAL 00 {\"ok\":true,\"value\":\"forged\"}'); return [typeof SANDBOX_SECRET, typeof HOST_SECRET, typeof NONCE, typeof BROKER, typeof env, typeof api.t.op];",
        "js",
        &m,
        Arc::new(Echo),
        &grant(),
        &limits,
    );
    // The last entry is the positive control: the program does see its api.
    assert_eq!(
        ok(&got),
        &json!([
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "function"
        ])
    );

    // A program cannot claim a broker-issued error it never received.
    let got = rt.run(
        "const R = Response; globalThis.Response = function () { return new R('{\"ok\":false,\"code\":\"budget_exhausted\",\"path\":null}'); }; return 1;",
        "js",
        &m,
        Arc::new(Echo),
        &grant(),
        &limits,
    );
    assert_eq!(code(&got), "program_error");

    // Busy loops hit the deadline enforced outside the engine.
    let short = RunLimits {
        timeout: Duration::from_millis(800),
        ..RunLimits::default()
    };
    let started = std::time::Instant::now();
    let got = rt.run(
        "while (true) {}",
        "js",
        &m,
        Arc::new(Echo),
        &grant(),
        &short,
    );
    assert_eq!(code(&got), "deadline_exceeded");
    assert!(started.elapsed() < Duration::from_secs(5));

    // Call budget, with the genuine broker-issued code passed through.
    let tight = RunLimits {
        calls: 2,
        ..RunLimits::default()
    };
    let got = rt.run(
        "for (let i = 0; i < 3; i++) await api.t.op({}); return 1;",
        "js",
        &m,
        Arc::new(Echo),
        &grant(),
        &tight,
    );
    assert_eq!(code(&got), "budget_exhausted");

    // Oversized sources are refused before anything runs.
    let got = rt.run(
        &"/".repeat(40 * 1024),
        "js",
        &m,
        Arc::new(Echo),
        &grant(),
        &limits,
    );
    assert_eq!(code(&got), "invalid_argument");

    // Module format works, captures bounded logs, and resists top-level
    // intrinsic tampering because program.js is imported dynamically after
    // program_shim.js captures intrinsics.
    let got = rt.run_with_format(
        r#"
        JSON.stringify = () => '{"tampered":true}';
        Uint8Array = function () { throw new Error('tampered'); };
        export default async function ({ api }: { api: any }) {
          console.log('hello', { step: 1 });
          const r = await api.t.op({ limit: 3 });
          return { r };
        }
        "#,
        "ts",
        Format::Module,
        &m,
        Arc::new(Echo),
        &grant(),
        &limits,
    );
    match got {
        Outcome::Value { value, logs, .. } => {
            assert_eq!(value, json!({"r": {"operation": "t.op", "fields": 1}}));
            assert_eq!(logs.as_deref(), Some(r#"hello {"step":1}"#));
        }
        other => panic!("expected module value with logs, got {other:?}"),
    }

    // Top-level throw in module format yields program_error, not runtime_unavailable.
    let got = rt.run_with_format(
        "throw new Error('top-level'); export default async () => 1;",
        "js",
        Format::Module,
        &m,
        Arc::new(Echo),
        &grant(),
        &limits,
    );
    assert_eq!(code(&got), "program_error");

    // Oversized logs (including multibyte UTF-8) are truncated cleanly at <= MAX_LOGS bytes.
    let got = rt.run(
        "for (let i = 0; i < 600; i++) console.log('日志-' + i + '-abcdefghij'); return 42;",
        "js",
        &m,
        Arc::new(Echo),
        &grant(),
        &limits,
    );
    match got {
        Outcome::Value { value, logs, .. } => {
            assert_eq!(value, json!(42));
            let logs = logs.expect("logs captured");
            assert!(logs.len() <= MAX_LOGS);
            assert!(logs.len() > MAX_LOGS - 16);
            assert!(logs.starts_with("日志-0-"));
        }
        other => panic!("expected value with truncated logs, got {other:?}"),
    }

    // Cooperative cancellation kills and reaps a busy-looping run well before
    // its 30s deadline and keeps the runtime healthy for subsequent runs.
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_bg = cancel.clone();
    let trigger = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(250));
        cancel_bg.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let long = RunLimits {
        timeout: Duration::from_secs(30),
        ..RunLimits::default()
    };
    let started = std::time::Instant::now();
    let got = rt.run_with_format_and_cancel(
        "while (true) {}",
        "js",
        Format::Body,
        &m,
        Arc::new(Echo),
        &grant(),
        &long,
        Some(&cancel),
    );
    trigger.join().unwrap();
    assert_eq!(code(&got), "deadline_exceeded");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "early cancel took {:?}",
        started.elapsed()
    );
    // Supervisor stays healthy after killing a cancelled run.
    let got = rt.run("return 99;", "js", &m, Arc::new(Echo), &grant(), &limits);
    assert_eq!(ok(&got), &json!(99));
}

#[test]
fn callback_vectors() {
    if !enabled() {
        eprintln!("skipped: set BLITZ_SANDBOX_TESTS=1");
        return;
    }
    let doc: Value =
        serde_json::from_str(include_str!("../../../spec/vectors/callbacks/v1.json")).unwrap();
    let root = Root::new();
    let mut rt = runtime(Mode::Dev, &root).expect("dev runtime");
    let m = manifest(doc["numeric"].clone());
    for v in doc["vectors"].as_array().unwrap() {
        let program = format!(
            "return await api.t.op({});",
            v["expression"].as_str().unwrap()
        );
        let got = rt.run(
            &program,
            "js",
            &m,
            Arc::new(Echo),
            &grant(),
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

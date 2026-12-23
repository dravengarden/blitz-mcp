//! Programs that really run. They need Node.js 24 or later on the search path.
#![cfg(unix)]

use blitz_codeact::{
    CodeAct, CodeActEngine, CodeActError, CodeActFailure, CodeActLimits, CodeActOverflow, Language,
    Namespace, NodeRunner, ReadMethod, Registry, Runner, RunnerFuture, RunnerRequest,
};
use blitz_protocol::{ResourceUri, now_ms, rmcp::model::CallToolResult, to_json};
use blitz_resources::{MemoryOverflowStore, OverflowStore};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Deserialize, JsonSchema)]
struct Search {
    query: String,
}

/// The query selects what the handler does.
fn registry() -> Registry<()> {
    let search = ReadMethod::new(
        "Search sample notes",
        r#"return await sdk.notes.search({ query: "a" })"#,
        |input: Search, ()| async move {
            match input.query.as_str() {
                "internal" => Err(std::io::Error::other("synthetic-internal-detail").into()),
                "missing" => Err(CodeActError::new("note_not_found", "No such note")),
                "stall" => std::future::pending().await,
                _ => Ok(vec![input.query]),
            }
        },
    )
    .unwrap();
    let notes = Namespace::new("Sample notes").method("search", search);
    Registry::new("sdk", [("notes", notes)]).unwrap()
}

fn node() -> NodeRunner {
    let path = std::env::var_os("PATH").unwrap();
    let node = std::env::split_paths(&path)
        .map(|directory| directory.join("node"))
        .find(|node| node.is_file())
        .expect("Node.js is on the search path");
    NodeRunner::new(node).unwrap()
}

fn fake_node() -> NodeRunner {
    NodeRunner::new(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake_node.sh")).unwrap()
}

fn engine(runner: impl Runner + 'static, limits: CodeActLimits) -> CodeActEngine<()> {
    CodeActEngine::new(registry(), runner, limits).unwrap()
}

async fn run(engine: &CodeActEngine<()>, code: &str) -> Result<Value, Box<CodeActFailure>> {
    engine.run(code, Language::Ts, None, ()).await
}

async fn refused(engine: &CodeActEngine<()>, code: &str) -> CodeActFailure {
    *run(engine, code).await.unwrap_err()
}

const fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

#[tokio::test]
async fn programs_call_the_sdk_concurrently() {
    let engine = engine(node(), CodeActLimits::default());
    let code = r#"
        const rows: string[][] = await Promise.all(["a", "b"].map((query) => sdk.notes.search({ query })));
        return { rows: rows.flat(), half: "😀".slice(0, 1), n: 1.0 };"#;
    assert_eq!(
        run(&engine, code).await.unwrap(),
        json!({"rows": ["a", "b"], "half": "\u{fffd}", "n": 1})
    );
    let nothing = run(&engine, "await sdk.notes.search({ query: 'a' })").await;
    assert_eq!(nothing.unwrap(), Value::Null);
}

#[tokio::test]
async fn failures_explain_the_correction() {
    let engine = engine(node(), CodeActLimits::default());
    let query = |query: &str| format!("return await sdk.notes.search({{ query: '{query}' }})");

    let internal = refused(&engine, &query("internal")).await;
    assert_eq!(internal.code, "handler_error");
    assert!(!format!("{internal:?}").contains("synthetic-internal-detail"));
    assert_eq!(
        refused(&engine, &query("missing")).await.code,
        "note_not_found"
    );

    let typo = refused(&engine, "return await sdk.notes.search({ qurey: 'a' })").await;
    assert_eq!(typo.hint.unwrap(), "Did you mean `query`?");
    let caught =
        "try { await sdk.notes.search({}) } catch (e) { return [e.code, e.invalid_field] }";
    assert_eq!(
        run(&engine, caught).await.unwrap(),
        json!(["invalid_argument", "query"])
    );

    // Computed names evade the check of the program; the function still does not exist.
    let computed = refused(&engine, r#"return await sdk["notes"]["send"]({})"#).await;
    assert_eq!(computed.code, "unknown_symbol");
    assert_eq!(computed.symbol.unwrap(), "sdk.notes.send");

    let thrown = refused(&engine, "\nreturn null.x").await;
    assert_eq!(thrown.code, "runtime_error");
    assert!(thrown.message.starts_with("TypeError: "));
    assert!(thrown.message.ends_with("(line 2)"));
    // Only V8 checks regular expressions.
    let pattern = refused(&engine, "\nreturn /(/").await;
    assert_eq!(pattern.code, "syntax_error");
    assert!(pattern.message.ends_with("(line 2)"), "{}", pattern.message);
    let nested = "let a = []; for (let i = 0; i < 500; i++) a = [a]; return a";
    assert_eq!(refused(&engine, nested).await.code, "runtime_error");
}

/// Runs another source than the one that the engine has checked.
struct Unchecked(NodeRunner, &'static str);

impl Runner for Unchecked {
    fn run(&self, request: RunnerRequest) -> RunnerFuture {
        self.0.run(RunnerRequest {
            source: self.1.into(),
            ..request
        })
    }
}

#[tokio::test]
async fn programs_have_no_host_access() {
    let code = r#"
        const attempt = async (f) => { try { return String(await f()); } catch { return "denied"; } };
        const names = ["process", "require", "fetch", "Buffer", "setTimeout", "console", "WebAssembly"];
        const imported = await import("node:fs").catch((e) => e);
        return [
          names.filter((name) => name in globalThis),
          typeof imported.readFileSync,
          await attempt(() => eval("1")),
          await attempt(() => sdk.notes.search.constructor("return process")()),
          await attempt(() => imported.constructor.constructor("return process")().pid),
        ];"#;
    let engine = engine(Unchecked(node(), code), CodeActLimits::default());
    assert_eq!(
        run(&engine, "return 1").await.unwrap(),
        json!([[], "undefined", "denied", "denied", "denied"])
    );
}

#[tokio::test]
async fn output_of_the_process_is_untrusted() {
    let fake = |source| {
        let limits = CodeActLimits {
            max_result_bytes: 4096,
            ..CodeActLimits::default()
        };
        engine(Unchecked(fake_node(), source), limits)
    };
    for source in [
        "not-json",
        "unknown-type",
        "exit",
        "same-id",
        "forged-failure",
    ] {
        let failure = refused(&fake(source), "return 1").await;
        assert_eq!(failure.code, "runner_error", "{source}");
    }
    let flood = refused(&fake("flood"), "return 1").await;
    assert_eq!(flood.code, "result_too_large");
    // Cargo sets this variable for the test.
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    assert_eq!(
        run(&fake("environment"), "return 1").await.unwrap(),
        "unset"
    );

    let absent = NodeRunner::new("/nonexistent/node").unwrap();
    let absent = engine(absent, CodeActLimits::default());
    assert_eq!(refused(&absent, "return 1").await.code, "runner_error");
    assert!(NodeRunner::new("node").is_err());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn descendants_die_with_the_program() {
    // Its background loop has the same command line.
    let descendants = || {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_node.sh");
        let runs_script = |process: &std::fs::DirEntry| {
            std::fs::read(process.path().join("cmdline"))
                .is_ok_and(|line| String::from_utf8_lossy(&line).contains(script))
        };
        let processes = std::fs::read_dir("/proc").unwrap().flatten();
        processes.filter(runs_script).count()
    };
    let engine = engine(
        Unchecked(fake_node(), "descendant"),
        CodeActLimits::default(),
    );
    let (stopped, ()) = tokio::join!(
        engine.run("return 1", Language::Ts, Some(ms(1000)), ()),
        eventually(|| descendants() >= 2),
    );
    assert_eq!(stopped.unwrap_err().code, "timeout");
    eventually(|| descendants() == 0).await;
}

async fn eventually(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + ms(5000);
    while !condition() {
        assert!(Instant::now() < deadline, "the condition never held");
        tokio::time::sleep(ms(10)).await;
    }
}

#[tokio::test]
async fn limits_stop_a_program() {
    let limits = CodeActLimits {
        max_calls: 3,
        max_result_bytes: 1002,
        max_code_bytes: 100,
        ..CodeActLimits::default()
    };
    let engine = engine(node(), limits);
    for code in [
        "while (true) {}",
        "for (;;) await null",
        "return await sdk.notes.search({ query: 'stall' })",
    ] {
        let stopped = engine.run(code, Language::Ts, Some(ms(300)), ()).await;
        assert_eq!(stopped.unwrap_err().code, "timeout", "{code}");
    }
    let code = "for (;;) { try { await sdk.notes.search({ query: 'a' }) } catch {} }";
    let calls = refused(&engine, code).await;
    assert_eq!(calls.code, "call_limit");
    assert_eq!(calls.symbol.unwrap(), "sdk.notes.search");

    assert!(run(&engine, "return 'x'.repeat(1000)").await.is_ok());
    for code in ["return 'x'.repeat(1001)", "return 'x'.repeat(5e6)"] {
        assert_eq!(refused(&engine, code).await.code, "result_too_large");
    }

    assert_eq!(refused(&engine, " \n").await.code, "invalid_request");
    assert_eq!(
        refused(&engine, &"1".repeat(101)).await.code,
        "invalid_request"
    );
    for timeout in [Duration::ZERO, ms(60_001)] {
        let refused = engine
            .run("return 1", Language::Ts, Some(timeout), ())
            .await;
        assert_eq!(refused.unwrap_err().invalid_field.unwrap(), "timeout_ms");
    }
    let unlimited = CodeActLimits {
        max_calls: 0,
        ..CodeActLimits::default()
    };
    assert!(CodeActEngine::new(registry(), node(), unlimited).is_err());
}

type Started = Arc<Mutex<Vec<(String, oneshot::Sender<()>)>>>;

/// Finishes a program only when the test says so, even after cancellation.
#[derive(Default)]
struct Manual(Started);

impl Runner for Manual {
    fn run(&self, request: RunnerRequest) -> RunnerFuture {
        let (finish, finished) = oneshot::channel();
        let source = request.source.trim().to_owned();
        self.0.lock().unwrap().push((source, finish));
        Box::pin(async move {
            let _ = finished.await;
            Ok(Value::Null)
        })
    }
}

#[tokio::test]
async fn programs_are_admitted_in_order() {
    let runner = Manual::default();
    let started = Arc::clone(&runner.0);
    let sources = || -> Vec<String> {
        let started = started.lock().unwrap();
        started.iter().map(|(source, _)| source.clone()).collect()
    };
    let limits = CodeActLimits {
        max_concurrent: 1,
        max_queued: 2,
        ..CodeActLimits::default()
    };
    let engine = Arc::new(engine(runner, limits));
    let spawn = |code: &'static str| {
        let engine = Arc::clone(&engine);
        tokio::spawn(async move { engine.run(code, Language::Js, Some(ms(5000)), ()).await })
    };
    let first = spawn("return 1");
    eventually(|| sources().len() == 1).await;
    let dropped = spawn("return 2");
    tokio::time::sleep(ms(20)).await;
    let third = spawn("return 3");
    tokio::time::sleep(ms(20)).await;
    assert_eq!(refused(&engine, "return 4").await.code, "busy");
    dropped.abort();
    let _ = dropped.await;
    // The dropped request gave its place in the queue back, but not a slot.
    let waited = engine.run("return 5", Language::Js, Some(ms(20)), ()).await;
    assert_eq!(waited.unwrap_err().code, "busy");

    let finish = |index: usize| {
        let entry = started.lock().unwrap().remove(index);
        entry.1.send(()).unwrap();
    };
    finish(0);
    assert!(first.await.unwrap().is_ok());
    eventually(|| sources() == ["return 3"]).await;
    finish(0);
    assert!(third.await.unwrap().is_ok());

    // A program that timed out holds its slot until the runner has finished.
    let stopped = engine.run("return 6", Language::Js, Some(ms(50)), ()).await;
    assert_eq!(stopped.unwrap_err().code, "timeout");
    let waited = engine.run("return 7", Language::Js, Some(ms(20)), ()).await;
    assert_eq!(waited.unwrap_err().code, "busy");
    finish(0);
    let last = spawn("return 8");
    eventually(|| sources() == ["return 8"]).await;
    finish(0);
    assert!(last.await.unwrap().is_ok());
}

#[tokio::test]
async fn a_panicking_runner_frees_its_slot() {
    struct Panicking;
    impl Runner for Panicking {
        fn run(&self, _: RunnerRequest) -> RunnerFuture {
            Box::pin(async { panic!("synthetic") })
        }
    }
    let limits = CodeActLimits {
        max_concurrent: 1,
        max_queued: 0,
        ..CodeActLimits::default()
    };
    let engine = engine(Panicking, limits);
    for _ in 0..2 {
        assert_eq!(refused(&engine, "return 1").await.code, "runner_error");
    }
}

async fn call(tool: &CodeAct<()>, arguments: Value, principal: &str) -> CallToolResult {
    let arguments = arguments.as_object().cloned();
    tool.call(arguments, (), principal, &CancellationToken::new())
        .await
}

fn structured(result: &CallToolResult) -> &Value {
    result.structured_content.as_ref().unwrap()
}

#[tokio::test]
async fn the_tool_answers_help_and_programs() {
    let engine = engine(node(), CodeActLimits::default());
    let tool = CodeAct::new(engine, CodeActOverflow::InlineBounded).unwrap();
    let listing = to_json(&CodeAct::<()>::tool("notes_read", "Read notes")).unwrap();
    assert_eq!(listing["annotations"]["readOnlyHint"], true);
    assert!(listing.to_string().len() < 1024);

    let help = call(&tool, json!({"help": "index"}), "sample").await;
    assert_eq!(structured(&help)["topics"], json!(["index"]));
    let result = call(
        &tool,
        json!({"code": "return 1", "timeout_ms": 5000}),
        "sample",
    )
    .await;
    let wire = to_json(&result).unwrap();
    assert_eq!(wire["structuredContent"], json!({"result": 1}));
    assert_eq!(wire["content"][0]["text"], r#"{"result":1}"#);

    for (arguments, field) in [
        (json!({}), Value::Null),
        (json!({"help": "index", "code": "return 1"}), Value::Null),
        (json!({"code": 1}), Value::Null),
        (
            json!({"code": "return 1", "timeout_ms": 1.5}),
            json!("timeout_ms"),
        ),
        (
            json!({"code": "return 1", "timeout_ms": -1}),
            json!("timeout_ms"),
        ),
        (
            json!({"code": "return 1", "timeout_ms": 1e300}),
            json!("timeout_ms"),
        ),
    ] {
        let refused = call(&tool, arguments.clone(), "sample").await;
        assert_eq!(refused.is_error, Some(true));
        let error = &structured(&refused)["error"];
        assert_eq!(error["code"], "invalid_request", "{arguments}");
        assert_eq!(error["invalid_field"], field, "{arguments}");
    }

    let cancelled = CancellationToken::new();
    let arguments = json!({"code": "while (true) {}"}).as_object().cloned();
    let (stopped, ()) = tokio::join!(tool.call(arguments, (), "sample", &cancelled), async {
        tokio::time::sleep(ms(50)).await;
        cancelled.cancel();
    });
    assert_eq!(structured(&stopped)["error"]["code"], "aborted");
}

#[tokio::test]
async fn large_results_are_stored_privately() {
    let root = ResourceUri::new("blitz://results").unwrap();
    let store = Arc::new(MemoryOverflowStore::new(root, 1, 4096).unwrap());
    let overflow = |ttl_ms| CodeActOverflow::ResourceLink {
        store: Arc::clone(&store) as Arc<dyn OverflowStore>,
        inline_bytes: 200,
        ttl_ms,
    };
    let engine = || engine(node(), CodeActLimits::default());
    assert!(CodeAct::new(engine(), overflow(0)).is_err());
    let tool = CodeAct::new(engine(), overflow(60_000)).unwrap();
    let repeat = |count: usize| json!({"code": format!("return 'x'.repeat({count})")});

    // The text copy does not count towards the threshold.
    let near = call(&tool, repeat(120), "sample").await;
    assert_eq!(structured(&near)["result"], "x".repeat(120));
    let anonymous = call(&tool, repeat(1000), "").await;
    assert_eq!(
        structured(&anonymous)["error"]["code"],
        "overflow_unavailable"
    );

    let large = to_json(&call(&tool, repeat(1000), "sample").await).unwrap();
    assert_eq!(large["structuredContent"]["overflow"], true);
    assert_eq!(large["content"][0]["type"], "resource_link");
    let uri = ResourceUri::new(large["content"][0]["uri"].as_str().unwrap()).unwrap();
    let now = now_ms().unwrap();
    assert!(store.read(&uri, "another", now).is_err());
    let stored = to_json(&store.read(&uri, "sample", now).unwrap()).unwrap();
    let text = stored["contents"][0]["text"].as_str().unwrap();
    assert!(text.contains(&"x".repeat(1000)));

    let full = call(&tool, repeat(1000), "sample").await;
    assert_eq!(structured(&full)["error"]["code"], "overflow_unavailable");
}

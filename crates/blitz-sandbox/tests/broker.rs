//! Broker protocol tests over a real Unix socket (no sandbox needed).

use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use blitz_core::budget::RunBudget;
use blitz_core::frame::mac;
use blitz_core::ingress::Canon;
use blitz_sandbox::broker::{Broker, CallContext, Handler, HandlerError, Output, Settlement};
use serde_json::{Value, json};

struct Fixed;
impl Handler for Fixed {
    fn call(&self, _: &str, args: &Canon, _: &CallContext) -> Result<Output, HandlerError> {
        match args {
            Canon::Obj(o) if o.get("id") == Some(&Canon::Str("big".into())) => Ok(Output {
                value: json!({"ok": true, "price": 9007199254740993u64}),
                rows: 1,
            }),
            Canon::Obj(o) if o.get("id") == Some(&Canon::Str("fail".into())) => Err(HandlerError {
                code: "db timeout at 10.0.0.5".into(),
                settlement: Settlement::Unknown,
            }),
            _ => Ok(Output {
                value: json!({"ok": true}),
                rows: 1,
            }),
        }
    }
}

const SANDBOX: &[u8] = b"sandbox-secret";
const HOST: &[u8] = b"host-secret";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn start(calls: u64) -> (Broker, std::path::PathBuf, Dir) {
    let mut b = [0u8; 6];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").unwrap(), &mut b).unwrap();
    let dir = std::path::PathBuf::from("/tmp").join(format!("bb-{}", hex(&b)));
    std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let m = json!({"manifest_version": "1", "server": {"name": "t", "revision": "1"}, "operations": [
        {"name": "t.get", "kind": "read", "summary": "s",
         "input": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}, "additionalProperties": false},
         "output": {"type": "object", "properties": {"ok": {"type": "boolean"}, "price": {"type": "integer"}}, "additionalProperties": false},
         "numeric": {"/output/price": "int53"}, "scope": {"resource": "t"}, "budgets": {"max_rows": 10, "max_bytes": 1000, "timeout_ms": 1000}},
        {"name": "t.act", "kind": "action", "summary": "s",
         "input": {"type": "object"}, "output": {"type": "object"}, "numeric": {}, "scope": {"resource": "t"},
         "budgets": {"max_rows": 1, "max_bytes": 1000, "timeout_ms": 1000}, "action": {"guarantee": "none"}}]});
    let manifest = blitz_manifest::parse(m.to_string().as_bytes()).unwrap();
    let path = dir.join("b.sock");
    let broker = Broker::start(
        &path,
        blitz_core::frame::Secrets {
            sandbox: SANDBOX.to_vec(),
            host: HOST.to_vec(),
        },
        &manifest,
        RunBudget::new(calls, 1000, 1 << 20),
        Instant::now() + Duration::from_secs(30),
        Arc::new(Fixed),
        Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    )
    .unwrap();
    (broker, path, Dir(dir))
}

fn post(path: &std::path::Path, call: u64, body: &str, good_mac: bool) -> Option<Value> {
    let mut s = UnixStream::connect(path).unwrap();
    let tag = if good_mac {
        hex(&mac(SANDBOX, format!("{call}\n{body}").as_bytes()))
    } else {
        "00".repeat(32)
    };
    write!(s, "POST /call HTTP/1.1\r\nx-blitz-mac: {tag}\r\nx-blitz-call: {call}\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    let (head, reply) = resp.split_once("\r\n\r\n")?;
    let got_tag = head
        .lines()
        .find_map(|l| l.strip_prefix("x-blitz-mac: "))
        .unwrap();
    assert_eq!(
        got_tag,
        hex(&mac(HOST, format!("{call}\n{reply}").as_bytes())),
        "reply must be signed for call {call}"
    );
    Some(serde_json::from_str(reply).unwrap())
}

fn req(op: &str, args: Value) -> String {
    json!({"operation": op, "arguments": args}).to_string()
}

#[test]
fn broker_protocol() {
    let (broker, path, _dir) = start(4);
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"value": {"ok": true}}))
    );
    // Actions are not dispatchable.
    assert_eq!(
        post(&path, 2, &req("t.act", json!({})), true),
        Some(json!({"error": "unknown_operation"}))
    );
    // Input schema enforced.
    assert_eq!(
        post(&path, 3, &req("t.get", json!({})), true),
        Some(json!({"error": "invalid_argument"}))
    );
    // Call ids are retired on first authenticated use, even after refusals.
    assert_eq!(
        post(&path, 2, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"error": "call_id_reuse"}))
    );
    // Bad MAC: no signed reply at all.
    assert_eq!(
        post(&path, 4, &req("t.get", json!({"id": "a"})), false),
        None
    );
    // Duplicate keys are rejected by the strict parser on the original bytes.
    let dup = r#"{"operation":"t.get","operation":"t.act","arguments":{"id":"a"}}"#;
    assert_eq!(
        post(&path, 5, dup, true),
        Some(json!({"error": "duplicate_key"}))
    );
    // Output numeric grammar: an unsafe integer is never released.
    assert_eq!(
        post(&path, 6, &req("t.get", json!({"id": "big"})), true),
        Some(json!({"error": "backend_error"}))
    );
    // Handler diagnostics never reach programs.
    assert_eq!(
        post(&path, 7, &req("t.get", json!({"id": "fail"})), true),
        Some(json!({"error": "backend_error"}))
    );
    // Budget: 4 calls dispatched (1, 6, 7 and 8); the fifth is refused.
    assert_eq!(
        post(&path, 8, &req("t.get", json!({"id": "b"})), true),
        Some(json!({"value": {"ok": true}}))
    );
    assert_eq!(
        post(&path, 9, &req("t.get", json!({"id": "c"})), true),
        Some(json!({"error": "budget_exhausted"}))
    );
    // Oversized headers are refused before allocation grows.
    let mut s = UnixStream::connect(&path).unwrap();
    let _ =
        s.write_all(format!("POST / HTTP/1.1\r\nx-pad: {}\r\n\r\n", "a".repeat(20_000)).as_bytes());
    let mut resp = String::new();
    let _ = s.read_to_string(&mut resp);
    assert!(resp.is_empty(), "{resp}");
    let stats = broker.finish();
    assert_eq!(stats.calls, 4);
    // The handler failure with Settlement::Unknown stays outstanding, so
    // the run must not be published as complete.
    assert_eq!(stats.unresolved, 1);
}

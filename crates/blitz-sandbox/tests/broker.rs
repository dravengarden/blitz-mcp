//! Broker protocol tests over a real Unix socket (no sandbox needed).

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use blitz_core::budget::RunBudget;
use blitz_core::frame::mac;
use blitz_core::ingress::Canon;
use blitz_sandbox::broker::{Broker, CallContext, Handler, HandlerError, Output};
use serde_json::{Value, json};

struct Echo;
impl Handler for Echo {
    fn call(&self, _: &str, _: &Canon, _: &CallContext) -> Result<Output, HandlerError> {
        Ok(Output {
            value: json!({"ok": true}),
            rows: 1,
        })
    }
}

const SANDBOX: &[u8] = b"sandbox-secret";
const HOST: &[u8] = b"host-secret";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn start(calls: u64) -> (Broker, std::path::PathBuf) {
    let dir = std::path::PathBuf::from("/tmp").join(format!("bb-{}-{}", std::process::id(), calls));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let m = json!({"manifest_version": "1", "server": {"name": "t", "revision": "1"}, "operations": [
        {"name": "t.get", "kind": "read", "summary": "s",
         "input": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}, "additionalProperties": false},
         "output": {"type": "object", "properties": {"ok": {"type": "boolean"}}, "additionalProperties": false},
         "numeric": {}, "scope": {"resource": "t"}, "budgets": {"max_rows": 10, "max_bytes": 1000, "timeout_ms": 1000}},
        {"name": "t.act", "kind": "action", "summary": "s",
         "input": {"type": "object"}, "output": {"type": "object"}, "numeric": {}, "scope": {"resource": "t"},
         "budgets": {"max_rows": 1, "max_bytes": 1000, "timeout_ms": 1000}, "action": {"guarantee": "none"}}]});
    let manifest = blitz_manifest::parse(m.to_string().as_bytes()).unwrap();
    let path = dir.join("b.sock");
    let broker = Broker::start(
        &path,
        SANDBOX.to_vec(),
        HOST.to_vec(),
        &manifest,
        RunBudget::new(calls, u64::MAX, 1 << 20),
        Instant::now() + Duration::from_secs(30),
        Arc::new(Echo),
    )
    .unwrap();
    (broker, path)
}

fn post(path: &std::path::Path, body: &str, tag: Option<String>, call: u64) -> Value {
    let mut s = UnixStream::connect(path).unwrap();
    let tag = tag.unwrap_or_else(|| hex(&mac(SANDBOX, body.as_bytes())));
    write!(s, "POST /call HTTP/1.1\r\nx-blitz-mac: {tag}\r\nx-blitz-call: {call}\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    let (head, reply) = resp.split_once("\r\n\r\n").unwrap();
    let got_tag = head
        .lines()
        .find_map(|l| l.strip_prefix("x-blitz-mac: "))
        .unwrap();
    assert_eq!(
        got_tag,
        hex(&mac(HOST, format!("{call}\n{reply}").as_bytes())),
        "reply must be signed for call {call}"
    );
    serde_json::from_str(reply).unwrap()
}

#[test]
fn broker_protocol() {
    let (broker, path) = start(3);
    let call = |n: u64, op: &str, args: Value| {
        json!({"call": n, "operation": op, "arguments": args}).to_string()
    };
    assert_eq!(
        post(&path, &call(1, "t.get", json!({"id": "a"})), None, 1),
        json!({"value": {"ok": true}})
    );
    // Actions are not dispatchable.
    assert_eq!(
        post(&path, &call(2, "t.act", json!({})), None, 2),
        json!({"error": "unknown_operation"})
    );
    // Input schema enforced.
    assert_eq!(
        post(&path, &call(3, "t.get", json!({})), None, 3),
        json!({"error": "invalid_argument"})
    );
    // Call ids are never reused.
    assert_eq!(
        post(&path, &call(1, "t.get", json!({"id": "a"})), None, 1),
        json!({"error": "call_id_reuse"})
    );
    // Bad MAC.
    assert_eq!(
        post(
            &path,
            &call(4, "t.get", json!({"id": "a"})),
            Some("00".repeat(32)),
            4
        ),
        json!({"error": "bad_auth"})
    );
    // Duplicate keys are rejected by the strict parser.
    let dup = r#"{"call":5,"operation":"t.get","operation":"t.act","arguments":{"id":"a"}}"#;
    assert_eq!(post(&path, dup, None, 5), json!({"error": "duplicate_key"}));
    // Budget: 3 calls total, one already used.
    assert_eq!(
        post(&path, &call(6, "t.get", json!({"id": "b"})), None, 6),
        json!({"value": {"ok": true}})
    );
    assert_eq!(
        post(&path, &call(7, "t.get", json!({"id": "c"})), None, 7),
        json!({"value": {"ok": true}})
    );
    assert_eq!(
        post(&path, &call(8, "t.get", json!({"id": "d"})), None, 8),
        json!({"error": "budget_exhausted"})
    );
    // Oversized headers are refused before allocation grows.
    let mut s = UnixStream::connect(&path).unwrap();
    let _ =
        s.write_all(format!("POST / HTTP/1.1\r\nx-pad: {}\r\n\r\n", "a".repeat(20_000)).as_bytes());
    let mut resp = String::new();
    let _ = s.read_to_string(&mut resp);
    assert!(resp.contains("malformed_request"), "{resp}");
    let stats = broker.finish();
    assert_eq!(stats.calls, 3);
}

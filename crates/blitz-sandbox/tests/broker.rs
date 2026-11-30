//! Broker protocol tests over a real Unix socket (no sandbox needed).

use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use blitz_core::budget::RunBudget;
use blitz_core::frame::mac;
use blitz_core::ingress::Canon;
use blitz_sandbox::broker::{
    Broker, CallContext, Capacity, Grant, Handler, HandlerError, MAX_CONNECTIONS, Output, Refusal,
    Scope, Settlement,
};
use serde_json::{Value, json};

fn allow() -> Result<Scope, Refusal> {
    Ok(Scope {
        scopes: vec!["tenant:t".into()],
    })
}

struct Fixed;
impl Handler for Fixed {
    fn authorize(&self, _: &Grant, _: &str, _: &Canon, _: Instant) -> Result<Scope, Refusal> {
        allow()
    }

    fn call(&self, _: &str, args: &Canon, _: &CallContext) -> Result<Output, HandlerError> {
        match args {
            Canon::Obj(o) if o.get("id") == Some(&Canon::Str("big".into())) => Ok(Output {
                value: json!({"ok": true, "price": 9007199254740993u64}),
                rows: 1,
                bytes_read: 0,
            }),
            Canon::Obj(o) if o.get("id") == Some(&Canon::Str("fail".into())) => Err(HandlerError {
                code: "db timeout at 10.0.0.5".into(),
                settlement: Settlement::Unknown,
            }),
            // Completes after the operation deadline (timeout_ms 1000).
            Canon::Obj(o) if o.get("id") == Some(&Canon::Str("slow".into())) => {
                std::thread::sleep(Duration::from_millis(1100));
                Ok(Output {
                    value: json!({"ok": true}),
                    rows: 1,
                    bytes_read: 0,
                })
            }
            _ => Ok(Output {
                value: json!({"ok": true}),
                rows: 1,
                bytes_read: 0,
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

/// Fails every call with work guaranteed to stop at a fixed instant.
struct Pending(Instant);
impl Handler for Pending {
    fn authorize(&self, _: &Grant, _: &str, _: &Canon, _: Instant) -> Result<Scope, Refusal> {
        allow()
    }

    fn call(&self, _: &str, _: &Canon, _: &CallContext) -> Result<Output, HandlerError> {
        Err(HandlerError {
            code: "capacity".into(),
            settlement: Settlement::PendingUntil(self.0),
        })
    }
}

fn start(calls: u64) -> (Broker, std::path::PathBuf, Dir) {
    start_with(calls, Arc::new(Fixed), Arc::new(Capacity::default()))
}

fn start_with(
    calls: u64,
    handler: Arc<dyn Handler>,
    capacity: Arc<Capacity>,
) -> (Broker, std::path::PathBuf, Dir) {
    start_manifest(manifest(), calls, handler, capacity)
}

fn manifest() -> Value {
    json!({"manifest_version": "1", "server": {"name": "t", "revision": "1"}, "operations": [
        {"name": "t.get", "kind": "read", "summary": "s",
         "input": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}, "additionalProperties": false},
         "output": {"type": "object", "properties": {"ok": {"type": "boolean"}, "price": {"type": "integer"}}, "additionalProperties": false},
         "numeric": {"/output/price": "int53"}, "scope": {"resource": "t"}, "budgets": {"max_rows": 10, "max_bytes": 1000, "timeout_ms": 1000}},
        {"name": "t.act", "kind": "action", "summary": "s",
         "input": {"type": "object"}, "output": {"type": "object"}, "numeric": {}, "scope": {"resource": "t"},
         "budgets": {"max_rows": 1, "max_bytes": 1000, "timeout_ms": 1000}, "action": {"guarantee": "none"}},
        {"name": "t.open", "kind": "read", "summary": "s",
         "input": {"type": "object", "properties": {"ids": {"anyOf": [
             {"type": "array", "items": {"type": "integer"}}, {"type": "object"}]}}},
         "output": {"type": "object"},
         "numeric": {"/input/ids/*": "int53"}, "scope": {"resource": "t"}, "budgets": {"max_rows": 10, "max_bytes": 1000, "timeout_ms": 1000}}]})
}

fn grant(scopes: &[&str]) -> Grant {
    Grant {
        session: "s1".into(),
        revision: "1".into(),
        scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
    }
}

fn start_manifest(
    m: Value,
    calls: u64,
    handler: Arc<dyn Handler>,
    capacity: Arc<Capacity>,
) -> (Broker, std::path::PathBuf, Dir) {
    start_full(
        m,
        RunBudget::new(calls, 1000, 1 << 20),
        handler,
        grant(&["tenant:t", "op:t.get", "op:t.open"]),
        capacity,
    )
}

fn start_full(
    m: Value,
    budget: RunBudget,
    handler: Arc<dyn Handler>,
    grant: Grant,
    capacity: Arc<Capacity>,
) -> (Broker, std::path::PathBuf, Dir) {
    let mut b = [0u8; 6];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").unwrap(), &mut b).unwrap();
    let dir = std::path::PathBuf::from("/tmp").join(format!("bb-{}", hex(&b)));
    std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let manifest = blitz_manifest::parse(m.to_string().as_bytes()).unwrap();
    let path = dir.join("b.sock");
    let broker = Broker::start(
        &path,
        blitz_core::frame::Secrets {
            sandbox: SANDBOX.to_vec(),
            host: HOST.to_vec(),
        },
        &manifest,
        budget,
        Instant::now() + Duration::from_secs(30),
        handler,
        grant,
        capacity,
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
    let header = |name: &str| {
        head.lines()
            .find_map(|l| l.strip_prefix(name))
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        header("x-blitz-mac: "),
        hex(&mac(HOST, format!("{call}\n{reply}").as_bytes())),
        "reply must be signed for call {call}"
    );
    let expires = header("x-blitz-expires: ");
    assert_eq!(
        header("x-blitz-expires-mac: "),
        hex(&mac(HOST, format!("{call}\nexpires {expires}").as_bytes())),
        "expiry must be signed for call {call}"
    );
    let mut v: Value = serde_json::from_str(reply).unwrap();
    // Value replies bind their absolute expiry into the signed body.
    if let Some(o) = v.as_object_mut().filter(|o| o.contains_key("value")) {
        let at = o.remove("expires_at_ms").and_then(|x| x.as_u64()).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        assert!(at >= now, "value released after its expiry");
        assert_eq!(at.to_string(), expires);
    }
    Some(v)
}

/// Connect, send, and report whether any reply bytes came back.
fn refused(path: &std::path::Path, call: u64, body: &str) -> bool {
    let mut s = UnixStream::connect(path).unwrap();
    let tag = hex(&mac(SANDBOX, format!("{call}\n{body}").as_bytes()));
    let _ = write!(
        s,
        "POST /call HTTP/1.1\r\nx-blitz-mac: {tag}\r\nx-blitz-call: {call}\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut resp = Vec::new();
    let _ = s.read_to_end(&mut resp);
    resp.is_empty()
}

fn wait_for(cond: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(Instant::now() < until, "condition not reached");
        std::thread::sleep(Duration::from_millis(2));
    }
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
    assert_eq!(
        post(&path, 7, &req("t.get", json!({"id": "b"})), true),
        Some(json!({"value": {"ok": true}}))
    );
    // Handler diagnostics never reach programs.
    assert_eq!(
        post(&path, 8, &req("t.get", json!({"id": "fail"})), true),
        Some(json!({"error": "backend_error"}))
    );
    // Budget: 4 calls dispatched (1, 6, 7 and 8); the fifth is refused.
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

#[test]
fn late_value_is_refused() {
    let (broker, path, _dir) = start(4);
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "slow"})), true),
        Some(json!({"error": "deadline_exceeded"}))
    );
    // The late result was never sized: byte spending is closed for the run.
    assert_eq!(
        post(&path, 2, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"error": "budget_exhausted"}))
    );
    let stats = broker.finish();
    assert_eq!((stats.calls, stats.unresolved), (1, 0));
    // The whole byte reservation (max_bytes 1000) stays charged.
    assert_eq!(stats.bytes, 1000);
}

#[test]
fn expired_pending_work_releases_permits_for_later_brokers() {
    let capacity = Arc::new(Capacity::default());
    let until = Instant::now() + Duration::from_millis(1500);
    // One run holds at most one call's backend work, so fill the runtime
    // with pending work from several runs.
    let mut runs = Vec::new();
    for n in 1..=MAX_CONNECTIONS {
        let (a, path_a, dir_a) = start_with(4, Arc::new(Pending(until)), capacity.clone());
        assert_eq!(
            post(&path_a, 1, &req("t.get", json!({"id": "a"})), true),
            Some(json!({"error": "capacity"}))
        );
        // Only the pending holds remain once the connection is gone.
        wait_for(|| capacity.in_use() == n);
        // Waiting cannot help a later call of the same run: the pending
        // work outlasts its deadline, so it is refused at once (while the
        // runtime still has a connection permit to admit it).
        if n < MAX_CONNECTIONS {
            let started = Instant::now();
            assert_eq!(
                post(&path_a, 2, &req("t.get", json!({"id": "a"})), true),
                Some(json!({"error": "capacity"}))
            );
            assert!(started.elapsed() < Duration::from_millis(500));
            wait_for(|| capacity.in_use() == n);
        }
        runs.push((a, dir_a));
    }
    // A run cannot be published while its work may still be running.
    for (a, _dir) in runs {
        let stats = a.finish();
        assert_eq!((stats.calls, stats.unresolved), (1, 1));
    }
    let (b, path_b, _dir_b) = start_with(4, Arc::new(Fixed), capacity.clone());
    assert!(refused(&path_b, 1, &req("t.get", json!({"id": "a"}))));
    while Instant::now() <= until {
        std::thread::sleep(Duration::from_millis(20));
    }
    // A later broker sweeps the expired holds recorded by the first ones.
    assert_eq!(
        post(&path_b, 2, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"value": {"ok": true}}))
    );
    assert_eq!(b.finish().unresolved, 0);
    assert_eq!(capacity.in_use(), 0);
}

/// Grants reads by a mutable allow-list (empty after revocation), records
/// the scope each call received, and panics in `authorize` on request.
struct Granted {
    allowed: Mutex<Vec<String>>,
    stale: AtomicBool,
    calls: AtomicUsize,
}

impl Handler for Granted {
    fn authorize(
        &self,
        _: &Grant,
        operation: &str,
        args: &Canon,
        _: Instant,
    ) -> Result<Scope, Refusal> {
        if let Canon::Obj(o) = args
            && o.get("id") == Some(&Canon::Str("panic".into()))
        {
            panic!("authorizer failure");
        }
        if self.stale.load(Ordering::SeqCst) {
            return Err(Refusal::GrantStale);
        }
        if !self.allowed.lock().unwrap().iter().any(|o| o == operation) {
            return Err(Refusal::PermissionDenied);
        }
        Ok(Scope {
            scopes: vec![format!("op:{operation}")],
        })
    }

    fn call(&self, operation: &str, _: &Canon, ctx: &CallContext) -> Result<Output, HandlerError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(ctx.scope.scopes, vec![format!("op:{operation}")]);
        Ok(Output {
            value: json!({"ok": true}),
            rows: 1,
            bytes_read: 0,
        })
    }
}

#[test]
fn every_call_needs_a_fresh_grant_decision() {
    let handler = Arc::new(Granted {
        allowed: Mutex::new(vec!["t.get".into()]),
        stale: AtomicBool::new(false),
        calls: AtomicUsize::new(0),
    });
    let (broker, path, _dir) = start_with(10, handler.clone(), Arc::new(Capacity::default()));
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"value": {"ok": true}}))
    );
    // A registered read outside the grant is refused at admission.
    assert_eq!(
        post(&path, 2, &req("t.open", json!({})), true),
        Some(json!({"error": "permission_denied"}))
    );
    // Revoked after discovery: refused, never dispatched.
    handler.allowed.lock().unwrap().clear();
    assert_eq!(
        post(&path, 3, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"error": "permission_denied"}))
    );
    handler.stale.store(true, Ordering::SeqCst);
    assert_eq!(
        post(&path, 4, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"error": "grant_stale"}))
    );
    // A panicking authorizer denies (fail-closed).
    handler.stale.store(false, Ordering::SeqCst);
    handler.allowed.lock().unwrap().push("t.get".into());
    assert_eq!(
        post(&path, 5, &req("t.get", json!({"id": "panic"})), true),
        Some(json!({"error": "permission_denied"}))
    );
    let stats = broker.finish();
    assert_eq!(handler.calls.load(Ordering::SeqCst), 1);
    // Refusals reserve nothing: one call, no budget beyond it.
    assert_eq!((stats.calls, stats.refused, stats.rows), (1, 4, 1));
    assert_eq!(stats.unresolved, 0);
}

#[test]
fn input_wildcards_match_array_items_only() {
    let (broker, path, _dir) = start(10);
    assert_eq!(
        post(&path, 1, &req("t.open", json!({"ids": [1, 2]})), true),
        Some(json!({"value": {"ok": true}}))
    );
    // `{"0": 1}` satisfies the open-object branch of the schema, but its
    // number is not an array item: undeclared.
    assert_eq!(
        post(&path, 2, &req("t.open", json!({"ids": {"0": 1}})), true),
        Some(json!({"error": "undeclared_number"}))
    );
    assert_eq!(broker.finish().calls, 1);
}

#[test]
fn many_children_under_a_long_key_validate_quickly() {
    let (broker, path, _dir) = start(10);
    // ~400 KiB key with ~150k children: rebuilding the path per child would
    // copy tens of gigabytes.
    let key = "k".repeat(400_000);
    let body = req("t.open", json!({ key: vec![""; 150_000] }));
    assert!(body.len() < 1 << 20);
    let started = Instant::now();
    assert_eq!(
        post(&path, 1, &body, true),
        Some(json!({"value": {"ok": true}}))
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    broker.finish();
}

/// Fails with known usage, or returns an oversized value.
struct Usage;
impl Handler for Usage {
    fn authorize(&self, _: &Grant, _: &str, _: &Canon, _: Instant) -> Result<Scope, Refusal> {
        allow()
    }

    fn call(&self, _: &str, args: &Canon, _: &CallContext) -> Result<Output, HandlerError> {
        match args {
            Canon::Obj(o) if o.get("id") == Some(&Canon::Str("huge".into())) => Ok(Output {
                value: json!({"ok": true, "pad": "x".repeat(5000)}),
                rows: 1,
                bytes_read: 0,
            }),
            _ => Err(HandlerError {
                code: "capacity".into(),
                settlement: Settlement::Done {
                    rows: 2,
                    bytes: 300,
                },
            }),
        }
    }
}

#[test]
fn failed_and_oversized_reads_are_charged() {
    let (broker, path, _dir) = start_with(10, Arc::new(Usage), Arc::new(Capacity::default()));
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"error": "capacity"}))
    );
    // The oversized result's true size is unknown: at least the whole
    // reservation (max_bytes 1000) is charged and byte spending closes.
    assert_eq!(
        post(&path, 2, &req("t.get", json!({"id": "huge"})), true),
        Some(json!({"error": "result_too_large"}))
    );
    assert_eq!(
        post(&path, 3, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"error": "budget_exhausted"}))
    );
    let stats = broker.finish();
    assert_eq!((stats.calls, stats.rows), (2, 3));
    assert!(stats.bytes >= 300 + 1000, "{}", stats.bytes);
}

/// Sleeps in the handler and records the peak number of concurrent calls.
struct Slow {
    now: AtomicUsize,
    peak: AtomicUsize,
}
impl Handler for Slow {
    fn authorize(&self, _: &Grant, _: &str, _: &Canon, _: Instant) -> Result<Scope, Refusal> {
        allow()
    }

    fn call(&self, _: &str, _: &Canon, _: &CallContext) -> Result<Output, HandlerError> {
        let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(n, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(150));
        self.now.fetch_sub(1, Ordering::SeqCst);
        Ok(Output {
            value: json!({"ok": true}),
            rows: 1,
            bytes_read: 0,
        })
    }
}

#[test]
fn a_run_holds_backend_work_for_one_call_at_a_time() {
    let handler = Arc::new(Slow {
        now: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
    });
    let (broker, path, _dir) = start_with(10, handler.clone(), Arc::new(Capacity::default()));
    let path = Arc::new(path);
    let threads: Vec<_> = (1..=3u64)
        .map(|call| {
            let path = path.clone();
            std::thread::spawn(move || post(&path, call, &req("t.get", json!({"id": "a"})), true))
        })
        .collect();
    for t in threads {
        // Each queued call waits within its own deadline (1000 ms).
        assert_eq!(t.join().unwrap(), Some(json!({"value": {"ok": true}})));
    }
    assert_eq!(handler.peak.load(Ordering::SeqCst), 1);
    assert_eq!(broker.finish().calls, 3);
}

#[test]
fn work_without_a_guaranteed_stop_blocks_later_calls() {
    let (broker, path, _dir) = start(10);
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "fail"})), true),
        Some(json!({"error": "backend_error"}))
    );
    assert_eq!(
        post(&path, 2, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"error": "capacity"}))
    );
    let stats = broker.finish();
    assert_eq!((stats.calls, stats.unresolved), (1, 1));
}

/// Records every grant decision (session and deadline) and decides by the
/// run's grant: it admits `wide` (outside any grant) for session `s-wide`,
/// and otherwise the grant's own scopes. Optionally sleeps in `authorize`.
struct Recorder {
    seen: Mutex<Vec<(String, Instant)>>,
    authorizing: AtomicUsize,
    peak: AtomicUsize,
    sleep: Duration,
    calls: AtomicUsize,
}

impl Recorder {
    fn new(sleep: Duration) -> Self {
        Self {
            seen: Mutex::new(Vec::new()),
            authorizing: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            sleep,
            calls: AtomicUsize::new(0),
        }
    }
}

impl Handler for Recorder {
    fn authorize(
        &self,
        grant: &Grant,
        _: &str,
        _: &Canon,
        deadline: Instant,
    ) -> Result<Scope, Refusal> {
        let n = self.authorizing.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(n, Ordering::SeqCst);
        self.seen
            .lock()
            .unwrap()
            .push((grant.session.clone(), deadline));
        std::thread::sleep(self.sleep);
        self.authorizing.fetch_sub(1, Ordering::SeqCst);
        if grant.session == "s-wide" {
            return Ok(Scope {
                scopes: vec!["tenant:other".into()],
            });
        }
        Ok(Scope {
            scopes: grant.scopes.clone(),
        })
    }

    fn call(&self, _: &str, _: &Canon, ctx: &CallContext) -> Result<Output, HandlerError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Output {
            value: json!({"ok": ctx.scope.scopes == vec!["tenant:a".to_owned()]}),
            rows: 1,
            bytes_read: 0,
        })
    }
}

fn session(name: &str, scopes: &[&str]) -> Grant {
    Grant {
        session: name.into(),
        revision: "1".into(),
        scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
    }
}

#[test]
fn decisions_are_bound_to_the_runs_session_grant() {
    let handler = Arc::new(Recorder::new(Duration::ZERO));
    let capacity = Arc::new(Capacity::default());
    let budget = || RunBudget::new(10, 1000, 1 << 20);
    let (a, path_a, _da) = start_full(
        manifest(),
        budget(),
        handler.clone(),
        session("s-a", &["tenant:a"]),
        capacity.clone(),
    );
    let (b, path_b, _db) = start_full(
        manifest(),
        budget(),
        handler.clone(),
        session("s-wide", &["tenant:a"]),
        capacity.clone(),
    );
    let (c, path_c, _dc) = start_full(
        manifest(),
        budget(),
        handler.clone(),
        session("s-none", &[]),
        capacity,
    );
    let sent = Instant::now();
    assert_eq!(
        post(&path_a, 1, &req("t.get", json!({"id": "x"})), true),
        Some(json!({"value": {"ok": true}}))
    );
    // A decision outside the session's grant is intersected away: denied.
    assert_eq!(
        post(&path_b, 1, &req("t.get", json!({"id": "x"})), true),
        Some(json!({"error": "permission_denied"}))
    );
    // An empty grant admits nothing, without consulting the authorizer.
    assert_eq!(
        post(&path_c, 1, &req("t.get", json!({"id": "x"})), true),
        Some(json!({"error": "permission_denied"}))
    );
    let seen = handler.seen.lock().unwrap().clone();
    let sessions: Vec<&str> = seen.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(sessions, ["s-a", "s-wide"]);
    // The authorizer is given the call deadline (timeout_ms 1000).
    for (_, deadline) in &seen {
        assert!(*deadline > sent && *deadline <= sent + Duration::from_millis(1100));
    }
    assert_eq!(handler.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        (a.finish().calls, b.finish().calls, c.finish().calls),
        (1, 0, 0)
    );
}

#[test]
fn grant_lookups_wait_for_admission_and_release_the_slot() {
    // Calls budget exhausted: refused before any grant lookup.
    let handler = Arc::new(Recorder::new(Duration::ZERO));
    let (broker, path, _dir) = start_full(
        manifest(),
        RunBudget::new(1, 1000, 1 << 20),
        handler.clone(),
        session("s", &["tenant:a"]),
        Arc::new(Capacity::default()),
    );
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "x"})), true),
        Some(json!({"value": {"ok": true}}))
    );
    assert_eq!(
        post(&path, 2, &req("t.get", json!({"id": "x"})), true),
        Some(json!({"error": "budget_exhausted"}))
    );
    assert_eq!(handler.seen.lock().unwrap().len(), 1);
    assert_eq!(broker.finish().unresolved, 0);

    // Lookups of one run are serialized by the in-flight slot.
    let handler = Arc::new(Recorder::new(Duration::from_millis(100)));
    let (broker, path, _dir) = start_full(
        manifest(),
        RunBudget::new(10, 1000, 1 << 20),
        handler.clone(),
        session("s", &["tenant:a"]),
        Arc::new(Capacity::default()),
    );
    let path = Arc::new(path);
    let threads: Vec<_> = (1..=3u64)
        .map(|call| {
            let path = path.clone();
            std::thread::spawn(move || post(&path, call, &req("t.get", json!({"id": "x"})), true))
        })
        .collect();
    for t in threads {
        assert_eq!(t.join().unwrap(), Some(json!({"value": {"ok": true}})));
    }
    assert_eq!(handler.peak.load(Ordering::SeqCst), 1);
    assert_eq!(broker.finish().calls, 3);

    // A decision returned after the call deadline is refused, reserves
    // nothing, and gives the slot back.
    let handler = Arc::new(Recorder::new(Duration::from_millis(1100)));
    let (broker, path, _dir) = start_full(
        manifest(),
        RunBudget::new(10, 1000, 1 << 20),
        handler.clone(),
        session("s", &["tenant:a"]),
        Arc::new(Capacity::default()),
    );
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "x"})), true),
        Some(json!({"error": "deadline_exceeded"}))
    );
    let stats = broker.finish();
    assert_eq!((stats.calls, stats.refused, stats.unresolved), (0, 1, 0));
    assert_eq!(handler.calls.load(Ordering::SeqCst), 0);
}

fn enum_manifest() -> Value {
    let entries: Vec<String> = (0..64)
        .map(|i| format!("{i:02}{}", "e".repeat(2000)))
        .collect();
    json!({"manifest_version": "1", "server": {"name": "t", "revision": "1"}, "operations": [
        {"name": "t.pick", "kind": "read", "summary": "s",
         "input": {"type": "object", "properties": {"xs": {"type": "array", "items": {"enum": entries}}}},
         "output": {"type": "object"},
         "numeric": {}, "scope": {"resource": "t"}, "budgets": {"max_rows": 10, "max_bytes": 1000, "timeout_ms": 1000}}]})
}

#[test]
fn schema_validation_shares_the_input_work_allowance() {
    let (broker, path, _dir) = start_manifest(
        enum_manifest(),
        10,
        Arc::new(Fixed),
        Arc::new(Capacity::default()),
    );
    let last = format!("63{}", "e".repeat(2000));
    // A few values scan the enum within the allowance.
    assert_eq!(
        post(
            &path,
            1,
            &req("t.pick", json!({"xs": vec![last.clone(); 10]})),
            true
        ),
        Some(json!({"value": {"ok": true}}))
    );
    // Each value scans ~128k units of enum: 200 values exceed the
    // allowance and are refused before admission.
    let body = req("t.pick", json!({"xs": vec![last; 200]}));
    assert!(body.len() < 1 << 20);
    let started = Instant::now();
    assert_eq!(
        post(&path, 2, &body, true),
        Some(json!({"error": "invalid_argument"}))
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(broker.finish().calls, 1);
}

/// Returns a small value after reading `bytes_read` backend bytes.
struct Reads(u64);
impl Handler for Reads {
    fn authorize(&self, _: &Grant, _: &str, _: &Canon, _: Instant) -> Result<Scope, Refusal> {
        allow()
    }

    fn call(&self, _: &str, _: &Canon, _: &CallContext) -> Result<Output, HandlerError> {
        Ok(Output {
            value: json!({"ok": true}),
            rows: 2,
            bytes_read: self.0,
        })
    }
}

#[test]
fn discarded_backend_bytes_are_charged() {
    let (broker, path, _dir) = start_with(10, Arc::new(Reads(700)), Arc::new(Capacity::default()));
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"value": {"ok": true}}))
    );
    let stats = broker.finish();
    assert_eq!((stats.rows, stats.bytes), (2, 700));

    // Reading beyond the reservation (max_bytes 1000) is refused, charged,
    // and closes byte spending.
    let (broker, path, _dir) = start_with(10, Arc::new(Reads(5000)), Arc::new(Capacity::default()));
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"error": "result_too_large"}))
    );
    assert_eq!(
        post(&path, 2, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"error": "budget_exhausted"}))
    );
    assert_eq!(broker.finish().bytes, 5000);
}

/// Returns a value nested deeper than the broker's result depth bound.
struct Deep;
impl Handler for Deep {
    fn authorize(&self, _: &Grant, _: &str, _: &Canon, _: Instant) -> Result<Scope, Refusal> {
        allow()
    }

    fn call(&self, _: &str, _: &Canon, _: &CallContext) -> Result<Output, HandlerError> {
        let mut v = json!(true);
        for _ in 0..100_000 {
            v = Value::Array(vec![v]);
        }
        Ok(Output {
            value: Value::Object(serde_json::Map::from_iter([("ok".to_owned(), v)])),
            rows: 1,
            bytes_read: 0,
        })
    }
}

#[test]
fn deep_results_are_refused_and_dropped_safely() {
    let (broker, path, _dir) = start_with(10, Arc::new(Deep), Arc::new(Capacity::default()));
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"error": "result_too_large"}))
    );
    let stats = broker.finish();
    assert_eq!((stats.calls, stats.unresolved), (1, 0));
}

#[test]
fn literal_star_grammars_are_refused_at_registration() {
    let mut manifest = blitz_manifest::parse(manifest().to_string().as_bytes()).unwrap();
    // Constructed directly (bypassing manifest validation): a grammar on a
    // property literally named `*`.
    let op = manifest
        .operations
        .iter_mut()
        .find(|o| o.name == "t.get")
        .unwrap();
    op.input = json!({"type": "object", "properties": {"m": {"type": "object",
        "properties": {"*": {"type": "string"}}}}});
    op.numeric
        .insert("/input/m/*".into(), blitz_manifest::Grammar::DecimalString);
    let dir = std::env::temp_dir().join(format!("bb-star-{}", std::process::id()));
    std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let _dir = Dir(dir.clone());
    let err = Broker::start(
        &dir.join("b.sock"),
        blitz_core::frame::Secrets {
            sandbox: SANDBOX.to_vec(),
            host: HOST.to_vec(),
        },
        &manifest,
        RunBudget::new(1, 1, 1),
        Instant::now() + Duration::from_secs(5),
        Arc::new(Fixed),
        grant(&["tenant:t"]),
        Arc::new(Capacity::default()),
    )
    .err()
    .expect("refused");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    // Nothing was bound.
    assert!(!dir.join("b.sock").exists());
}

/// Records the grant identity each call carries; fails with a deterministic
/// overrun for `id: "big"`.
#[derive(Default)]
struct Identity(Mutex<Vec<(String, String)>>);
impl Handler for Identity {
    fn authorize(&self, _: &Grant, _: &str, _: &Canon, _: Instant) -> Result<Scope, Refusal> {
        allow()
    }

    fn call(&self, _: &str, args: &Canon, ctx: &CallContext) -> Result<Output, HandlerError> {
        self.0
            .lock()
            .unwrap()
            .push((ctx.session.clone(), ctx.grant_revision.clone()));
        match args {
            Canon::Obj(o) if o.get("id") == Some(&Canon::Str("big".into())) => Err(HandlerError {
                code: "result_too_large".into(),
                settlement: Settlement::Done { rows: 1, bytes: 10 },
            }),
            _ => Ok(Output {
                value: json!({"ok": true}),
                rows: 1,
                bytes_read: 0,
            }),
        }
    }
}

#[test]
fn calls_carry_the_admitting_grant_and_deterministic_overruns() {
    let handler = Arc::new(Identity::default());
    let mut g = session("s-id", &["tenant:t"]);
    g.revision = "rev-7".into();
    let (broker, path, _dir) = start_full(
        manifest(),
        RunBudget::new(4, 1000, 1 << 20),
        handler.clone(),
        g,
        Arc::new(Capacity::default()),
    );
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"id": "a"})), true),
        Some(json!({"value": {"ok": true}}))
    );
    // A handler's deterministic overrun reaches the program as such.
    assert_eq!(
        post(&path, 2, &req("t.get", json!({"id": "big"})), true),
        Some(json!({"error": "result_too_large"}))
    );
    assert_eq!(
        *handler.0.lock().unwrap(),
        vec![
            ("s-id".to_owned(), "rev-7".to_owned()),
            ("s-id".to_owned(), "rev-7".to_owned())
        ]
    );
    assert_eq!(broker.finish().unresolved, 0);
}

#[test]
fn grammar_declared_fields_refuse_other_value_kinds() {
    // The schema permits a boolean alternative; the declared grammar does
    // not, so only decimal strings (or null) are admitted there.
    let m = json!({"manifest_version": "1", "server": {"name": "t", "revision": "1"}, "operations": [
        {"name": "t.get", "kind": "read", "summary": "s",
         "input": {"type": "object", "properties": {"id": {"type": "string"},
             "amount": {"type": ["string", "boolean", "null"]}}},
         "output": {"type": "object", "properties": {"ok": {"type": "boolean"}}, "additionalProperties": false},
         "numeric": {"/input/amount": "decimal_string"}, "scope": {"resource": "t"},
         "budgets": {"max_rows": 10, "max_bytes": 1000, "timeout_ms": 1000}}]});
    let (broker, path, _dir) = start_manifest(m, 4, Arc::new(Fixed), Arc::new(Capacity::default()));
    assert_eq!(
        post(&path, 1, &req("t.get", json!({"amount": true})), true),
        Some(json!({"error": "invalid_argument"}))
    );
    assert_eq!(
        post(&path, 2, &req("t.get", json!({"amount": "1.50"})), true),
        Some(json!({"value": {"ok": true}}))
    );
    assert_eq!(
        post(&path, 3, &req("t.get", json!({"amount": null})), true),
        Some(json!({"value": {"ok": true}}))
    );
    let stats = broker.finish();
    assert_eq!((stats.calls, stats.refused), (2, 1));
}

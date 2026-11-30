//! Broker endpoint for one run: HTTP/1.1 over a private Unix socket.
//!
//! Admission is bounded (concurrent connections, absolute per-connection
//! deadline, header and body limits). Each request is authenticated with the
//! run's sandbox-direction HMAC over `call \n body`, where the call id comes
//! from the gateway and is retired on first authenticated use. The body is
//! decoded once by the core's strict parser, restricted to read operations,
//! checked against the input schema and grammar, admitted against the run
//! budget with exact per-call reservations, and handed to the integrator's
//! [`Handler`] with its deadline and allowances. Results are depth-, size-,
//! grammar- and schema-checked; usage is settled once. Every reply is signed
//! with the host-direction secret over `call \n reply`.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blitz_core::budget::{Reservation, RunBudget};
use blitz_core::frame::{constant_time_eq, mac};
use blitz_core::ingress::{Canon, Grammar, Raw, apply_grammar, parse, to_json};
use blitz_manifest::{Kind, Manifest, instance};
use serde_json::{Value, json};

const MAX_REQUEST: usize = 1 << 20;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADER_LINES: usize = 32;
const CONNECTION_DEADLINE: Duration = Duration::from_secs(5);
const MAX_CONNECTIONS: usize = 8;
const MAX_CALL_IDS: usize = 4096;
const MAX_RESULT_DEPTH: usize = 64;
/// Smallest reservation that can carry any JSON result.
const MIN_BYTES: u64 = 16;
/// Error codes a handler may surface to programs; anything else is mapped
/// to `backend_error` so backend diagnostics never reach a program.
const HANDLER_CODES: &[&str] = &[
    "not_found",
    "invalid_argument",
    "permission_denied",
    "deadline_exceeded",
    "capacity",
    "backend_error",
];

/// Per-call limits handed to the integrator: exactly what was reserved.
pub struct CallContext {
    /// Covers queueing and all backend work for this call.
    pub deadline: Instant,
    pub max_rows: u64,
    pub max_bytes: u64,
}

pub struct Output {
    pub value: Value,
    /// Rows the handler read to produce `value`.
    pub rows: u64,
}

/// What is known about backend work after a failure.
pub enum Settlement {
    /// The work has completed or never started; `rows` were read.
    Done { rows: u64 },
    /// Work may still run but is guaranteed to have stopped by `until`.
    PendingUntil(Instant),
    /// No evidence; the reservation stays held for the rest of the run.
    Unknown,
}

pub struct HandlerError {
    pub code: String,
    pub settlement: Settlement,
}

/// Integrator-provided read handler.
pub trait Handler: Send + Sync {
    fn call(
        &self,
        operation: &str,
        arguments: &Canon,
        ctx: &CallContext,
    ) -> Result<Output, HandlerError>;
}

#[derive(Debug, Default, Clone)]
pub struct Stats {
    /// Admitted dispatches (counted at dispatch, including failures).
    pub calls: u64,
    pub rows: u64,
    pub bytes: u64,
    pub refused: u64,
    /// Connections still active when the broker finished.
    pub unresolved: usize,
}

struct Op {
    input_numeric: BTreeMap<String, Grammar>,
    output_numeric: BTreeMap<String, Grammar>,
    input: Value,
    output: Value,
    max_rows: u64,
    max_bytes: u64,
    timeout: Duration,
}

struct State {
    closed: bool,
    seen: HashSet<u64>,
    budget: RunBudget,
    pending: Vec<(Reservation, Instant)>,
    stats: Stats,
}

impl State {
    fn sweep(&mut self) {
        let now = Instant::now();
        let (due, keep): (Vec<_>, Vec<_>) =
            self.pending.drain(..).partition(|(_, until)| *until <= now);
        self.pending = keep;
        for (r, _) in due {
            let _ = self.budget.expired(r);
        }
    }
}

struct Shared {
    sandbox_secret: Vec<u8>,
    host_secret: Vec<u8>,
    ops: BTreeMap<String, Op>,
    run_deadline: Instant,
    state: Mutex<State>,
    handler: Arc<dyn Handler>,
}

pub struct Broker {
    stop: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    accept: Option<std::thread::JoinHandle<()>>,
    shared: Arc<Shared>,
    finished: bool,
}

/// Read operations of a manifest, as the broker serves them.
pub fn read_ops(m: &Manifest) -> Vec<&blitz_manifest::Operation> {
    m.operations
        .iter()
        .filter(|o| o.kind == Kind::Read)
        .collect()
}

fn grammar(g: &blitz_manifest::Grammar) -> Grammar {
    match g {
        blitz_manifest::Grammar::Int53 => Grammar::Int53,
        blitz_manifest::Grammar::DecimalString => Grammar::DecimalString,
        blitz_manifest::Grammar::IdString => Grammar::IdString,
        blitz_manifest::Grammar::ProtocolNumber => Grammar::ProtocolNumber,
    }
}

/// Releases a connection permit even if the handler panics.
struct Permit(Arc<AtomicUsize>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Broker {
    pub fn start(
        path: &Path,
        sandbox_secret: Vec<u8>,
        host_secret: Vec<u8>,
        manifest: &Manifest,
        budget: RunBudget,
        run_deadline: Instant,
        handler: Arc<dyn Handler>,
    ) -> std::io::Result<Self> {
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let ops = read_ops(manifest)
            .into_iter()
            .map(|o| {
                let pick = |root: &str, prefix: &str| {
                    o.numeric
                        .iter()
                        .filter_map(|(k, g)| {
                            Some((format!("{root}{}", k.strip_prefix(prefix)?), grammar(g)))
                        })
                        .collect::<BTreeMap<_, _>>()
                };
                let op = Op {
                    input_numeric: pick("/input/arguments", "/input"),
                    output_numeric: pick("/output", "/output"),
                    input: o.input.clone(),
                    output: o.output.clone(),
                    max_rows: o.budgets.max_rows,
                    max_bytes: o.budgets.max_bytes,
                    timeout: Duration::from_millis(o.budgets.timeout_ms),
                };
                (o.name.clone(), op)
            })
            .collect();
        let shared = Arc::new(Shared {
            sandbox_secret,
            host_secret,
            ops,
            run_deadline,
            state: Mutex::new(State {
                closed: false,
                seen: HashSet::new(),
                budget,
                pending: Vec::new(),
                stats: Stats::default(),
            }),
            handler,
        });
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let (stop2, active2, shared2) = (stop.clone(), active.clone(), shared.clone());
        let accept = std::thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let accepted = Instant::now();
                        if active2.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                            active2.fetch_sub(1, Ordering::SeqCst);
                            drop(stream);
                            continue;
                        }
                        let permit = Permit(active2.clone());
                        let shared3 = shared2.clone();
                        std::thread::spawn(move || {
                            let _permit = permit;
                            connection(stream, accepted, &shared3);
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(2)),
                }
            }
        });
        Ok(Self {
            stop,
            active,
            accept: Some(accept),
            shared,
            finished: false,
        })
    }

    /// Close admission, wait boundedly for in-flight calls, and return the
    /// settled accounting (with any still-unresolved connections counted).
    pub fn finish(mut self) -> Stats {
        self.shutdown()
    }

    fn shutdown(&mut self) -> Stats {
        if !self.finished {
            self.finished = true;
            if let Ok(mut s) = self.shared.state.lock() {
                s.closed = true;
            }
            self.stop.store(true, Ordering::SeqCst);
            if let Some(t) = self.accept.take() {
                let _ = t.join();
            }
            let until = Instant::now() + CONNECTION_DEADLINE;
            while self.active.load(Ordering::SeqCst) > 0 && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let mut stats = self
            .shared
            .state
            .lock()
            .map(|mut s| {
                s.sweep();
                s.stats.clone()
            })
            .unwrap_or_default();
        stats.unresolved = self.active.load(Ordering::SeqCst);
        stats
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Request {
    call: u64,
    tag: [u8; 32],
    body: Vec<u8>,
}

fn read_request(stream: &mut UnixStream, deadline: Instant) -> Result<Request, ()> {
    let mut read = |buf: &mut [u8]| -> Result<usize, ()> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(());
        }
        stream.set_read_timeout(Some(left)).map_err(|_| ())?;
        stream.read(buf).map_err(|_| ())
    };
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEADER_BYTES || read(&mut byte)? != 1 {
            return Err(());
        }
        head.push(byte[0]);
    }
    let text = std::str::from_utf8(&head).map_err(|_| ())?;
    let lines: Vec<&str> = text.split("\r\n").filter(|l| !l.is_empty()).collect();
    if lines.len() > MAX_HEADER_LINES {
        return Err(());
    }
    let (mut len, mut tag, mut call) = (None, None, None);
    for line in lines.iter().skip(1) {
        let (k, v) = line.split_once(':').ok_or(())?;
        let v = v.trim();
        let set = |slot: &mut Option<String>| {
            if slot.replace(v.to_owned()).is_some() {
                Err(())
            } else {
                Ok(())
            }
        };
        match k.trim().to_ascii_lowercase().as_str() {
            "content-length" => set(&mut len)?,
            "x-blitz-mac" => set(&mut tag)?,
            "x-blitz-call" => set(&mut call)?,
            "transfer-encoding" => return Err(()),
            _ => {}
        }
    }
    let len: usize = len.ok_or(())?.parse().map_err(|_| ())?;
    let call: u64 = call.ok_or(())?.parse().map_err(|_| ())?;
    let tag_hex = tag.ok_or(())?;
    if len > MAX_REQUEST || !(1..=u64::from(u32::MAX)).contains(&call) || tag_hex.len() != 64 {
        return Err(());
    }
    let mut tag = [0u8; 32];
    for (i, chunk) in tag_hex.as_bytes().chunks(2).enumerate() {
        tag[i] =
            u8::from_str_radix(std::str::from_utf8(chunk).map_err(|_| ())?, 16).map_err(|_| ())?;
    }
    let mut body = vec![0; len];
    let mut at = 0;
    while at < len {
        let n = read(&mut body[at..])?;
        if n == 0 {
            return Err(());
        }
        at += n;
    }
    Ok(Request { call, tag, body })
}

fn connection(mut stream: UnixStream, accepted: Instant, shared: &Shared) {
    let deadline = accepted + CONNECTION_DEADLINE;
    // Framing failures are not attributable to an authenticated call: close
    // without a signed reply (the gateway reports a transport failure).
    let Ok(req) = read_request(&mut stream, deadline) else {
        return;
    };
    let mut prefixed = format!("{}\n", req.call).into_bytes();
    prefixed.extend_from_slice(&req.body);
    if !constant_time_eq(&mac(&shared.sandbox_secret, &prefixed), &req.tag) {
        return;
    }
    let reply = serve(req.call, &req.body, accepted, shared).to_string();
    let mut signed = format!("{}\n", req.call).into_bytes();
    signed.extend_from_slice(reply.as_bytes());
    let tag: String = mac(&shared.host_secret, &signed)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let _ = stream.set_write_timeout(Some(
        deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1)),
    ));
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nx-blitz-mac: {tag}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    );
}

fn refuse(shared: &Shared, code: &str) -> Value {
    if let Ok(mut s) = shared.state.lock() {
        s.stats.refused += 1;
    }
    json!({"error": code})
}

/// Depth bound computed iteratively (no recursion over handler data).
fn depth_within(v: &Value, max: usize) -> bool {
    let mut stack = vec![(v, 1usize)];
    while let Some((x, d)) = stack.pop() {
        if d > max {
            return false;
        }
        match x {
            Value::Array(a) => stack.extend(a.iter().map(|y| (y, d + 1))),
            Value::Object(o) => stack.extend(o.values().map(|y| (y, d + 1))),
            _ => {}
        }
    }
    true
}

/// Check handler output against the manifest's `/output` numeric grammar.
fn output_grammar_ok(v: &Value, path: &str, numeric: &BTreeMap<String, Grammar>) -> bool {
    let at = |p: &str| {
        let have: Vec<&str> = p.split('/').skip(1).collect();
        numeric.iter().find_map(|(pattern, g)| {
            let want: Vec<&str> = pattern.split('/').skip(1).collect();
            (want.len() == have.len() && want.iter().zip(&have).all(|(w, h)| *w == "*" || w == h))
                .then_some(*g)
        })
    };
    match v {
        Value::Number(n) => match at(path) {
            Some(Grammar::Int53 | Grammar::ProtocolNumber) => {
                n.as_i64().is_some_and(|i| i.unsigned_abs() < (1 << 53))
            }
            _ => false,
        },
        Value::String(s) => match at(path) {
            Some(Grammar::DecimalString) => {
                let u = s.strip_prefix('-').unwrap_or(s);
                let (i, f) = u.split_once('.').map_or((u, None), |(i, f)| (i, Some(f)));
                !i.is_empty()
                    && i.bytes().all(|b| b.is_ascii_digit())
                    && (i == "0" || !i.starts_with('0'))
                    && f.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
            }
            Some(Grammar::IdString) => s.len() <= 128,
            Some(Grammar::Int53) => false,
            _ => true,
        },
        Value::Array(a) => a
            .iter()
            .enumerate()
            .all(|(i, x)| output_grammar_ok(x, &format!("{path}/{i}"), numeric)),
        Value::Object(o) => o.iter().all(|(k, x)| {
            output_grammar_ok(
                x,
                &format!("{path}/{}", k.replace('~', "~0").replace('/', "~1")),
                numeric,
            )
        }),
        _ => true,
    }
}

fn serve(call: u64, body: &[u8], accepted: Instant, shared: &Shared) -> Value {
    // Retire the authenticated call id before any other outcome.
    {
        let Ok(mut st) = shared.state.lock() else {
            return json!({"error": "runtime_unavailable"});
        };
        if st.seen.len() >= MAX_CALL_IDS {
            st.stats.refused += 1;
            return json!({"error": "capacity"});
        }
        if !st.seen.insert(call) {
            st.stats.refused += 1;
            return json!({"error": "call_id_reuse"});
        }
    }
    let raw = match parse(body) {
        Ok(Raw::Obj(o)) => o,
        Ok(_) => return refuse(shared, "malformed_request"),
        Err(e) => return refuse(shared, e.code),
    };
    if raw.keys().any(|k| k != "operation" && k != "arguments") {
        return refuse(shared, "malformed_request");
    }
    let Some(Raw::Str(operation)) = raw.get("operation") else {
        return refuse(shared, "malformed_request");
    };
    // Only read operations are registered; actions are never dispatchable.
    let Some(op) = shared.ops.get(operation) else {
        return refuse(shared, "unknown_operation");
    };
    let canon = match apply_grammar(&Raw::Obj(raw.clone()), "/input", &op.input_numeric) {
        Ok(Canon::Obj(o)) => o,
        Ok(_) => return refuse(shared, "malformed_request"),
        Err(e) => return refuse(shared, e.code),
    };
    let arguments = canon.get("arguments").cloned().unwrap_or(Canon::Null);
    if instance::validate(&op.input, &to_json(&arguments)).is_err() {
        return refuse(shared, "invalid_argument");
    }
    let op_deadline = (accepted + op.timeout).min(shared.run_deadline);
    let (reservation, rows, bytes) = {
        let Ok(mut st) = shared.state.lock() else {
            return json!({"error": "runtime_unavailable"});
        };
        st.sweep();
        if st.closed || Instant::now() >= op_deadline {
            st.stats.refused += 1;
            return json!({"error": "deadline_exceeded"});
        }
        let (calls_left, rows_left, bytes_left) = st.budget.remaining();
        let rows = op.max_rows.min(rows_left);
        let bytes = op.max_bytes.min(bytes_left);
        if calls_left == 0 || rows == 0 || bytes < MIN_BYTES {
            st.stats.refused += 1;
            return json!({"error": "budget_exhausted"});
        }
        match st.budget.dispatch(rows, bytes) {
            Ok(r) => {
                st.stats.calls += 1;
                (r, rows, bytes)
            }
            Err(_) => {
                st.stats.refused += 1;
                return json!({"error": "budget_exhausted"});
            }
        }
    };
    let ctx = CallContext {
        deadline: op_deadline,
        max_rows: rows,
        max_bytes: bytes,
    };
    let result = shared.handler.call(operation, &arguments, &ctx);
    let late = Instant::now() > op_deadline;
    // Size and shape checks on handler data happen outside the lock.
    let checked = result.map(|out| {
        let sized =
            depth_within(&out.value, MAX_RESULT_DEPTH).then(|| out.value.to_string().len() as u64);
        (out, sized)
    });
    let Ok(mut st) = shared.state.lock() else {
        return json!({"error": "runtime_unavailable"});
    };
    match checked {
        Ok((out, sized)) => {
            let used_bytes = sized.unwrap_or(u64::MAX);
            let (r, b) = st
                .budget
                .settle(reservation, out.rows, used_bytes)
                .unwrap_or((rows, bytes));
            st.stats.rows += r;
            st.stats.bytes += b;
            if late {
                json!({"error": "deadline_exceeded"})
            } else if sized.is_none() || out.rows > rows || used_bytes > bytes {
                json!({"error": "result_too_large"})
            } else if !output_grammar_ok(&out.value, "/output", &op.output_numeric)
                || instance::validate(&op.output, &out.value).is_err()
            {
                json!({"error": "backend_error"})
            } else {
                json!({"value": out.value})
            }
        }
        Err(e) => {
            match e.settlement {
                Settlement::Done { rows: used } => {
                    if let Ok((r, b)) = st.budget.settle(reservation, used, 0) {
                        st.stats.rows += r;
                        st.stats.bytes += b;
                    }
                }
                Settlement::PendingUntil(until) => st.pending.push((reservation, until)),
                Settlement::Unknown => {}
            }
            let code = if HANDLER_CODES.contains(&e.code.as_str()) {
                e.code.as_str()
            } else {
                "backend_error"
            };
            json!({"error": code})
        }
    }
}

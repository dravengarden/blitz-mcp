//! Broker endpoint for one run: HTTP/1.1 over a private Unix socket.
//!
//! Admission is bounded (runtime-wide connection and unsettled-work permits,
//! absolute read deadline, header and body limits). Each request is
//! authenticated with the run's sandbox-direction HMAC over `call \n body`,
//! where the call id comes from the gateway and is retired on first
//! authenticated use. The body is decoded once by the core's strict parser,
//! restricted to read operations, checked against the input schema and
//! grammar, admitted against the run budget with exact per-call reservations,
//! and handed to the integrator's [`Handler`] with its deadline and
//! allowances. Releasable results are depth-, size-, grammar- and
//! schema-checked outside the lock (sized by a counting encoder that stops
//! at the reservation, after cheaper refusals such as lateness or excess
//! rows); usage is settled once, and a value is withheld unless settlement
//! succeeded. Every reply is signed with the host-direction secret over
//! `call \n reply`; value replies carry their absolute wall-clock expiry
//! (`expires_at_ms`), which the gateway enforces after verifying the
//! complete body, and are never written after their deadline. A signed
//! `x-blitz-expires` header lets the gateway classify a transfer cut off at
//! the deadline.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use blitz_core::budget::RunBudget;
use blitz_core::frame::{Secrets, constant_time_eq, mac};
use blitz_core::ingress::{Canon, Grammar, Raw, apply_grammar, parse, to_json};
use blitz_manifest::{Kind, Manifest, instance};
use serde_json::{Value, json};

const MAX_REQUEST: usize = 1 << 20;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADER_LINES: usize = 32;
const READ_DEADLINE: Duration = Duration::from_secs(5);
/// Error replies may be written briefly after a deadline (they release no
/// data); value replies never are.
const ERROR_GRACE: Duration = Duration::from_millis(250);
/// Concurrent broker connections plus unsettled dispatches, runtime-wide.
pub const MAX_CONNECTIONS: usize = 8;
const MAX_CALL_IDS: usize = 4096;
const MAX_RESULT_DEPTH: usize = 64;
/// Largest result payload; leaves room for the reply envelope within the
/// gateway's reply limit.
const MAX_PAYLOAD: u64 = (MAX_REQUEST - 1024) as u64;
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

/// Runtime-wide admission state shared by every broker of one runtime:
/// permits for live connections and unsettled backend work, plus the
/// guaranteed expiries of `PendingUntil` work. Expired holds are released at
/// every connection admission and at every broker's finish, so they never
/// outlive the broker that recorded them.
#[derive(Debug, Default)]
pub struct Capacity {
    permits: AtomicUsize,
    pending: Mutex<Vec<Instant>>,
}

impl Capacity {
    /// Permits currently held (connections plus unsettled work).
    pub fn in_use(&self) -> usize {
        self.permits.load(Ordering::SeqCst)
    }

    /// Release the permits of pending work that has reached its expiry.
    fn sweep(&self) {
        if let Ok(mut p) = self.pending.lock() {
            let now = Instant::now();
            let before = p.len();
            p.retain(|until| *until > now);
            self.permits.fetch_sub(before - p.len(), Ordering::SeqCst);
        }
    }

    fn try_acquire(&self) -> bool {
        self.sweep();
        if self.permits.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            self.permits.fetch_sub(1, Ordering::SeqCst);
            return false;
        }
        true
    }

    /// Hold a permit until `until` (released by a later sweep).
    fn hold_until(&self, until: Instant) {
        match self.pending.lock() {
            Ok(mut p) => {
                self.permits.fetch_add(1, Ordering::SeqCst);
                p.push(until);
            }
            // Without the expiry list the hold can never be released safely.
            Err(_) => self.hold_forever(),
        }
    }

    /// Hold a permit for the life of the runtime.
    fn hold_forever(&self) {
        self.permits.fetch_add(1, Ordering::SeqCst);
    }
}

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
    /// Work may still run but is guaranteed to have stopped by `until`; its
    /// usage is unknown, so the whole reservation is charged and the work
    /// stays outstanding until then.
    PendingUntil(Instant),
    /// No evidence: the whole reservation stays charged and the work stays
    /// outstanding for the life of the runtime.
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
    /// Dispatches or connections without completion evidence at finish.
    pub unresolved: usize,
}

/// A compiled `/output` pattern segment: `*` matches array items only.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pat {
    Item,
    Key(String),
}

/// A traversed value segment.
#[derive(Debug, Clone, Copy)]
enum Seg<'a> {
    Item,
    Key(&'a str),
}

impl Pat {
    fn matches(&self, seg: &Seg<'_>) -> bool {
        match (self, seg) {
            (Pat::Item, Seg::Item) => true,
            (Pat::Key(k), Seg::Key(h)) => k == h,
            _ => false,
        }
    }
}

struct Op {
    input_numeric: BTreeMap<String, Grammar>,
    output_numeric: Vec<(Vec<Pat>, Grammar)>,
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
    /// Dispatched calls without completion evidence.
    outstanding: usize,
    /// Calls whose backend work is guaranteed to stop by the given instant.
    pending: Vec<Instant>,
    /// Settlements the budget refused: accounting is no longer usable.
    unsettled: usize,
    stats: Stats,
}

struct Shared {
    sandbox_secret: Vec<u8>,
    host_secret: Vec<u8>,
    ops: BTreeMap<String, Op>,
    run_deadline: Instant,
    state: Mutex<State>,
    handler: Arc<dyn Handler>,
    /// Runtime-wide permits and pending expiries.
    capacity: Arc<Capacity>,
}

/// Resolve this run's pending work that has reached its guaranteed expiry
/// (the runtime-wide permits are released by [`Capacity::sweep`]).
fn sweep_run(st: &mut State) {
    let now = Instant::now();
    let before = st.pending.len();
    st.pending.retain(|until| *until > now);
    st.outstanding -= before - st.pending.len();
}

pub struct Broker {
    stop: Arc<AtomicBool>,
    /// This broker's connections still running.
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

fn unescape(seg: &str) -> String {
    seg.replace("~1", "/").replace("~0", "~")
}

/// Releases a connection permit (local and runtime-wide) even on panic.
struct Permit(Arc<AtomicUsize>, Arc<Capacity>);

impl Drop for Permit {
    fn drop(&mut self) {
        // Runtime-wide first, so a finished broker's capacity is settled.
        self.1.permits.fetch_sub(1, Ordering::SeqCst);
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Drop a value without recursion (deep values would overflow the stack).
fn drop_iteratively(v: Value) {
    let mut stack = vec![v];
    while let Some(mut x) = stack.pop() {
        match &mut x {
            Value::Array(a) => stack.extend(std::mem::take(a)),
            Value::Object(o) => stack.extend(std::mem::take(o).into_iter().map(|(_, y)| y)),
            _ => {}
        }
    }
}

impl Broker {
    pub fn start(
        path: &Path,
        secrets: Secrets,
        manifest: &Manifest,
        budget: RunBudget,
        run_deadline: Instant,
        handler: Arc<dyn Handler>,
        capacity: Arc<Capacity>,
    ) -> std::io::Result<Self> {
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let ops = read_ops(manifest)
            .into_iter()
            .map(|o| {
                let input_numeric = o
                    .numeric
                    .iter()
                    .filter_map(|(k, g)| {
                        Some((
                            format!("/input/arguments{}", k.strip_prefix("/input")?),
                            grammar(g),
                        ))
                    })
                    .collect();
                let output_numeric = o
                    .numeric
                    .iter()
                    .filter_map(|(k, g)| {
                        let rest = k.strip_prefix("/output")?;
                        let pattern = rest
                            .split('/')
                            .skip(1)
                            .map(|seg| match seg {
                                "*" => Pat::Item,
                                key => Pat::Key(unescape(key)),
                            })
                            .collect();
                        Some((pattern, grammar(g)))
                    })
                    .collect();
                let op = Op {
                    input_numeric,
                    output_numeric,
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
            sandbox_secret: secrets.sandbox,
            host_secret: secrets.host,
            ops,
            run_deadline,
            state: Mutex::new(State {
                closed: false,
                seen: HashSet::new(),
                budget,
                outstanding: 0,
                pending: Vec::new(),
                unsettled: 0,
                stats: Stats::default(),
            }),
            handler,
            capacity: capacity.clone(),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let (stop2, active2, shared2) = (stop.clone(), active.clone(), shared.clone());
        let accept = std::thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let accepted = Instant::now();
                        if !capacity.try_acquire() {
                            drop(stream);
                            continue;
                        }
                        active2.fetch_add(1, Ordering::SeqCst);
                        let permit = Permit(active2.clone(), capacity.clone());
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

    /// Close admission, wait boundedly for in-flight calls, and return one
    /// consistent snapshot of settled accounting and unresolved work.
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
            let until = Instant::now() + READ_DEADLINE;
            while self.active.load(Ordering::SeqCst) > 0 && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        self.shared.capacity.sweep();
        match self.shared.state.lock() {
            Ok(mut s) => {
                sweep_run(&mut s);
                let mut stats = s.stats.clone();
                // Connections, unsettled dispatches and refused settlements,
                // observed under the same lock that settlement takes.
                stats.unresolved = self.active.load(Ordering::SeqCst) + s.outstanding + s.unsettled;
                stats
            }
            // Poisoned accounting can never be published.
            Err(_) => Stats {
                unresolved: usize::MAX,
                ..Stats::default()
            },
        }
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

/// Write all bytes, recomputing the remaining time before every write.
fn write_by(stream: &mut UnixStream, bytes: &[u8], deadline: Instant) -> bool {
    let mut at = 0;
    while at < bytes.len() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || stream.set_write_timeout(Some(left)).is_err() {
            return false;
        }
        match stream.write(&bytes[at..]) {
            Ok(0) | Err(_) => return false,
            Ok(n) => at += n,
        }
    }
    true
}

/// Wall-clock milliseconds since the Unix epoch at which `deadline` falls
/// (rounded down, so never later than the monotonic deadline).
fn wall_ms(deadline: Instant) -> u64 {
    let (now, wall) = (
        Instant::now(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default(),
    );
    let at = if deadline >= now {
        wall + (deadline - now)
    } else {
        wall.saturating_sub(now - deadline)
    };
    u64::try_from(at.as_millis()).unwrap_or(u64::MAX)
}

fn sign(secret: &[u8], call: u64, bytes: &[u8]) -> String {
    let mut signed = format!("{call}\n").into_bytes();
    signed.extend_from_slice(bytes);
    mac(secret, &signed)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn connection(mut stream: UnixStream, accepted: Instant, shared: &Shared) {
    // Framing failures are not attributable to an authenticated call: close
    // without a signed reply (the gateway reports a transport failure).
    let Ok(req) = read_request(&mut stream, accepted + READ_DEADLINE) else {
        return;
    };
    let mut prefixed = format!("{}\n", req.call).into_bytes();
    prefixed.extend_from_slice(&req.body);
    if !constant_time_eq(&mac(&shared.sandbox_secret, &prefixed), &req.tag) {
        return;
    }
    let (reply, deadline) = serve(req.call, &req.body, accepted, shared);
    let expires_ms = wall_ms(deadline);
    let timeout = || json!({"error": "deadline_exceeded"}).to_string();
    // Value replies bind their absolute expiry into the signed body; the
    // gateway refuses them once it has passed.
    let (mut body, is_value) = match reply {
        Value::Object(mut o) if o.contains_key("value") && Instant::now() < deadline => {
            o.insert("expires_at_ms".into(), json!(expires_ms));
            (Value::Object(o).to_string(), true)
        }
        Value::Object(o) if o.contains_key("value") => {
            drop_iteratively(Value::Object(o));
            (timeout(), false)
        }
        other => (other.to_string(), false),
    };
    let mut tag = sign(&shared.host_secret, req.call, body.as_bytes());
    // Re-check after serializing and signing, immediately before committing
    // headers: a value that became late is replaced by the signed timeout.
    // Errors release no data and get a short grace so a timeout is
    // reported as such, not as a lost transport.
    let write_deadline = if is_value && Instant::now() < deadline {
        deadline
    } else {
        if is_value {
            body = timeout();
            tag = sign(&shared.host_secret, req.call, body.as_bytes());
        }
        deadline.max(Instant::now()) + ERROR_GRACE
    };
    let expires_tag = sign(
        &shared.host_secret,
        req.call,
        format!("expires {expires_ms}").as_bytes(),
    );
    let head = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nx-blitz-mac: {tag}\r\nx-blitz-expires: {expires_ms}\r\nx-blitz-expires-mac: {expires_tag}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = write_by(&mut stream, head.as_bytes(), write_deadline)
        && write_by(&mut stream, body.as_bytes(), write_deadline);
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

fn grammar_ok(g: &Grammar, x: &Value) -> bool {
    match g {
        Grammar::Int53 => x.is_null() || x.as_i64().is_some_and(|i| i.unsigned_abs() < (1 << 53)),
        Grammar::DecimalString => match x {
            Value::Null => true,
            Value::String(s) => {
                let u = s.strip_prefix('-').unwrap_or(s);
                let (i, f) = u.split_once('.').map_or((u, None), |(i, f)| (i, Some(f)));
                !i.is_empty()
                    && i.bytes().all(|b| b.is_ascii_digit())
                    && (i == "0" || !i.starts_with('0'))
                    && f.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
            }
            _ => false,
        },
        Grammar::IdString => x.is_null() || x.as_str().is_some_and(|s| s.len() <= 128),
        Grammar::ProtocolNumber => false,
    }
}

/// Check every value at a declared `/output` pointer against its grammar.
/// Segments are typed: a manifest `*` matches array items only, never an
/// object key spelled `*`. The caller bounds depth first (`depth_within`,
/// at most [`MAX_RESULT_DEPTH`]), so recursion is bounded; one path stack is
/// shared by the whole traversal (no per-sibling copies).
fn output_grammar_ok(v: &Value, numeric: &[(Vec<Pat>, Grammar)]) -> bool {
    fn walk<'a>(x: &'a Value, path: &mut Vec<Seg<'a>>, numeric: &[(Vec<Pat>, Grammar)]) -> bool {
        let declared = numeric.iter().find(|(p, _)| {
            p.len() == path.len() && p.iter().zip(path.iter()).all(|(w, h)| w.matches(h))
        });
        if let Some((_, g)) = declared {
            return grammar_ok(g, x);
        }
        match x {
            // A number without a declared grammar is never released.
            Value::Number(_) => false,
            Value::Array(a) => a.iter().all(|y| {
                path.push(Seg::Item);
                let ok = walk(y, path, numeric);
                path.pop();
                ok
            }),
            Value::Object(o) => o.iter().all(|(k, y)| {
                path.push(Seg::Key(k));
                let ok = walk(y, path, numeric);
                path.pop();
                ok
            }),
            _ => true,
        }
    }
    let mut path = Vec::with_capacity(MAX_RESULT_DEPTH);
    walk(v, &mut path, numeric)
}

/// Serialized size of `v`, counted without storing it; stops with `Err` as
/// soon as it exceeds `cap`, carrying the count reached (a lower bound).
fn encoded_size(v: &Value, cap: u64) -> Result<u64, u64> {
    struct Counter {
        n: u64,
        cap: u64,
    }
    impl Write for Counter {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.n = self.n.saturating_add(b.len() as u64);
            if self.n > self.cap {
                return Err(std::io::Error::other("result exceeds reservation"));
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c = Counter { n: 0, cap };
    match serde_json::to_writer(&mut c, v) {
        Ok(()) => Ok(c.n),
        Err(_) => Err(c.n),
    }
}

enum Checked {
    Release(Value),
    Refuse(&'static str),
}

fn serve(call: u64, body: &[u8], accepted: Instant, shared: &Shared) -> (Value, Instant) {
    let early = (accepted + READ_DEADLINE).min(shared.run_deadline);
    // Retire the authenticated call id before any other outcome.
    {
        let Ok(mut st) = shared.state.lock() else {
            return (json!({"error": "runtime_unavailable"}), early);
        };
        if st.seen.contains(&call) {
            st.stats.refused += 1;
            return (json!({"error": "call_id_reuse"}), early);
        }
        if st.seen.len() >= MAX_CALL_IDS {
            st.closed = true;
            st.stats.refused += 1;
            return (json!({"error": "capacity"}), early);
        }
        st.seen.insert(call);
    }
    let refuse = |code: &str, deadline: Instant| {
        if let Ok(mut s) = shared.state.lock() {
            s.stats.refused += 1;
        }
        (json!({"error": code}), deadline)
    };
    let raw = match parse(body) {
        Ok(Raw::Obj(o)) => o,
        Ok(_) => return refuse("malformed_request", early),
        Err(e) => return refuse(e.code, early),
    };
    if raw.keys().any(|k| k != "operation" && k != "arguments") {
        return refuse("malformed_request", early);
    }
    let Some(Raw::Str(operation)) = raw.get("operation") else {
        return refuse("malformed_request", early);
    };
    // Only read operations are registered; actions are never dispatchable.
    let Some(op) = shared.ops.get(operation) else {
        return refuse("unknown_operation", early);
    };
    let op_deadline = (accepted + op.timeout).min(shared.run_deadline);
    let canon = match apply_grammar(&Raw::Obj(raw.clone()), "/input", &op.input_numeric) {
        Ok(Canon::Obj(o)) => o,
        Ok(_) => return refuse("malformed_request", op_deadline),
        Err(e) => return refuse(e.code, op_deadline),
    };
    let arguments = canon.get("arguments").cloned().unwrap_or(Canon::Null);
    if Instant::now() >= op_deadline {
        return refuse("deadline_exceeded", op_deadline);
    }
    if instance::validate(&op.input, &to_json(&arguments)).is_err() {
        return refuse("invalid_argument", op_deadline);
    }
    let (reservation, rows, bytes) = {
        let Ok(mut st) = shared.state.lock() else {
            return (json!({"error": "runtime_unavailable"}), op_deadline);
        };
        sweep_run(&mut st);
        if st.closed || Instant::now() >= op_deadline {
            st.stats.refused += 1;
            return (json!({"error": "deadline_exceeded"}), op_deadline);
        }
        let (calls_left, rows_left, bytes_left) = st.budget.remaining();
        let rows = op.max_rows.min(rows_left);
        let bytes = op.max_bytes.min(bytes_left).min(MAX_PAYLOAD);
        if calls_left == 0 || rows == 0 || bytes == 0 {
            st.stats.refused += 1;
            return (json!({"error": "budget_exhausted"}), op_deadline);
        }
        match st.budget.dispatch(rows, bytes) {
            Ok(r) => {
                st.stats.calls += 1;
                st.outstanding += 1;
                (r, rows, bytes)
            }
            Err(_) => {
                st.stats.refused += 1;
                return (json!({"error": "budget_exhausted"}), op_deadline);
            }
        }
    };
    let ctx = CallContext {
        deadline: op_deadline,
        max_rows: rows,
        max_bytes: bytes,
    };
    // A panicking handler gives no evidence about its backend work.
    let result = catch_unwind(AssertUnwindSafe(|| {
        shared.handler.call(operation, &arguments, &ctx)
    }))
    .unwrap_or_else(|_| {
        Err(HandlerError {
            code: "backend_error".into(),
            settlement: Settlement::Unknown,
        })
    });
    let late = Instant::now() >= op_deadline;
    match result {
        Ok(out) => {
            // Decide outside the lock. Cheap refusals come first (no
            // traversal or encoding of a result that cannot be released);
            // the size is counted against the reservation, never buffered.
            let used_rows = out.rows;
            let refused = if late {
                Some("deadline_exceeded")
            } else if used_rows > rows || !depth_within(&out.value, MAX_RESULT_DEPTH) {
                Some("result_too_large")
            } else {
                None
            };
            let (used_bytes, checked) = match refused {
                // Unknown size: the whole byte reservation stays charged.
                Some(code) => {
                    drop_iteratively(out.value);
                    (bytes, Checked::Refuse(code))
                }
                None => match encoded_size(&out.value, bytes) {
                    Err(at_least) => (at_least, Checked::Refuse("result_too_large")),
                    Ok(size) => {
                        let checked = if !output_grammar_ok(&out.value, &op.output_numeric)
                            || instance::validate(&op.output, &out.value).is_err()
                        {
                            Checked::Refuse("backend_error")
                        } else {
                            Checked::Release(out.value)
                        };
                        (size, checked)
                    }
                },
            };
            // A value is released only after its usage is settled; a
            // poisoned lock or a refused settlement withholds it and leaves
            // the call unresolved, so the run is never published.
            let settled = match shared.state.lock() {
                Ok(mut st) => match st.budget.settle(reservation, used_rows, used_bytes) {
                    Ok((r, b)) => {
                        st.stats.rows = st.stats.rows.saturating_add(r);
                        st.stats.bytes = st.stats.bytes.saturating_add(b);
                        st.outstanding -= 1;
                        true
                    }
                    Err(_) => {
                        st.unsettled += 1;
                        false
                    }
                },
                Err(_) => false,
            };
            match checked {
                Checked::Release(v) if settled => (json!({"value": v}), op_deadline),
                Checked::Release(_) => (json!({"error": "runtime_unavailable"}), op_deadline),
                Checked::Refuse(code) => (json!({"error": code}), op_deadline),
            }
        }
        Err(e) => {
            // Runtime-wide holds do not depend on this run's accounting.
            match e.settlement {
                Settlement::PendingUntil(until) => shared.capacity.hold_until(until),
                Settlement::Unknown => shared.capacity.hold_forever(),
                Settlement::Done { .. } => {}
            }
            if let Ok(mut st) = shared.state.lock() {
                let charged = match e.settlement {
                    Settlement::Done { rows: used } => st.budget.settle(reservation, used, 0),
                    Settlement::PendingUntil(_) | Settlement::Unknown => {
                        st.budget.forfeit(reservation)
                    }
                };
                match charged {
                    Ok((r, b)) => {
                        st.stats.rows = st.stats.rows.saturating_add(r);
                        st.stats.bytes = st.stats.bytes.saturating_add(b);
                    }
                    Err(_) => st.unsettled += 1,
                }
                match e.settlement {
                    // Completion evidence (only once actually settled).
                    Settlement::Done { .. } if charged.is_ok() => st.outstanding -= 1,
                    // Outstanding until the guaranteed stop.
                    Settlement::PendingUntil(until) => st.pending.push(until),
                    // Outstanding forever: this run is never published.
                    _ => {}
                }
            }
            let code = if HANDLER_CODES.contains(&e.code.as_str()) {
                e.code.as_str()
            } else {
                "backend_error"
            };
            (json!({"error": code}), op_deadline)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matches_array_items_only() {
        let numeric = vec![(vec![Pat::Item], Grammar::Int53)];
        assert!(output_grammar_ok(&json!([1, 2, null]), &numeric));
        assert!(!output_grammar_ok(&json!([1.5]), &numeric));
        // A literal `*` key is not an array item: its number is undeclared.
        assert!(!output_grammar_ok(&json!({"*": 5}), &numeric));
        assert!(output_grammar_ok(&json!({"*": "x"}), &numeric));
        let keyed = vec![(
            vec![Pat::Key("items".into()), Pat::Item, Pat::Key("n".into())],
            Grammar::Int53,
        )];
        assert!(output_grammar_ok(
            &json!({"items": [{"n": 1}, {"n": 2}]}),
            &keyed
        ));
        assert!(!output_grammar_ok(
            &json!({"items": {"*": {"n": 1}}}),
            &keyed
        ));
    }

    #[test]
    fn encoded_size_stops_at_the_cap() {
        let v = json!({"a": "x".repeat(100)});
        let exact = v.to_string().len() as u64;
        assert_eq!(encoded_size(&v, exact), Ok(exact));
        assert!(encoded_size(&v, exact - 1).is_err());
    }
}

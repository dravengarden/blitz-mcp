//! Broker endpoint for one run: HTTP/1.1 over a private Unix socket.
//!
//! Admission is bounded (runtime-wide connection and unsettled-work permits,
//! absolute read deadline, header and body limits). Each request is
//! authenticated with the run's sandbox-direction HMAC over `call \n body`,
//! where the call id comes from the gateway and is retired on first
//! authenticated use. The body is decoded once by the core's strict parser,
//! restricted to read operations, and its arguments are checked against the
//! numeric grammar (typed segments matched incrementally per edge) and the
//! input schema under one work allowance and the call deadline. Admission
//! eligibility comes next (run open, budget left, and the run's single
//! in-flight slot acquired), then a fresh grant decision from the integrator
//! ([`Handler::authorize`], fail-closed, given the run's authenticated
//! [`Grant`] and the call deadline) intersected with that grant's scopes,
//! and only then a reservation against the run budget. The call is handed to
//! the integrator's [`Handler`] with its deadline, allowances and effective
//! scope, plus the admitting grant's session and revision. Releasable results are depth-, size-, grammar- and schema-checked
//! outside the lock (sized by a counting encoder that stops at the
//! reservation, after cheaper refusals such as lateness or excess rows);
//! every successful result of unknown size closes byte spending for the run;
//! usage (at least the backend bytes the handler reports reading) is settled
//! once, and a value is withheld unless settlement succeeded. Every reply is signed with the
//! host-direction secret over `call \n reply`; value replies carry their
//! absolute wall-clock expiry (`expires_at_ms`), which the gateway enforces
//! after verifying the complete body, and are never written after their
//! deadline. A signed `x-blitz-expires` header lets the gateway classify a
//! transfer cut off at the deadline.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use blitz_core::budget::RunBudget;
use blitz_core::frame::{Secrets, constant_time_eq, mac};
use blitz_core::ingress::{Canon, Grammar, Raw, parse, to_json};
use blitz_manifest::instance::{self, Meter, Stop};
use blitz_manifest::{Kind, Manifest};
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
/// Work allowance for validating one request's arguments, shared by grammar
/// matching and schema validation: nodes visited, pattern segments compared
/// (charged by key length), enum/const comparisons, map lookups (a request
/// within [`MAX_REQUEST`] has at most ~2^19 nodes). A request needing more is
/// refused with `invalid_argument` before admission.
const MAX_INPUT_WORK: u64 = 1 << 24;
/// The same allowance for checking one result (output grammar and schema).
const MAX_OUTPUT_WORK: u64 = 1 << 24;
/// Calls of one run that may hold backend work at once (in the handler, or
/// failed without completion evidence). The run budget has no time
/// dimension, so instead of reserving backend time each call waits (within
/// its own deadline, which covers queueing) until the previous one has
/// settled. Concurrent calls could each use the entire remaining duration;
/// serialized calls whose deadlines fall within the run deadline cannot
/// together exceed the run horizon *provided the adapter honors
/// `CallContext::deadline`*. The broker cannot interrupt a synchronous
/// [`Handler::call`]: a handler that ignores its deadline keeps the slot
/// (and its backend work) past the run deadline, and a failure may report
/// `Settlement::PendingUntil` with an expiry after the run deadline. Neither
/// releases the slot early: the run stays unpublishable until the handler
/// returns or the reported expiry passes, so the bound is conditional on the
/// adapter, not enforced by the broker.
const MAX_RUN_INFLIGHT: usize = 1;
/// Longest single wait for an in-flight call, so pending expiries are swept.
const INFLIGHT_POLL: Duration = Duration::from_millis(20);
/// Largest result payload; leaves room for the reply envelope within the
/// gateway's reply limit.
const MAX_PAYLOAD: u64 = (MAX_REQUEST - 1024) as u64;
/// Error codes a handler may surface to programs; anything else is mapped
/// to `backend_error` so backend diagnostics never reach a program.
const HANDLER_CODES: &[&str] = &[
    "not_found",
    "invalid_argument",
    "permission_denied",
    "grant_stale",
    "cursor_invalid",
    "deadline_exceeded",
    "capacity",
    "result_too_large",
    "backend_error",
    "operation_conflict",
    "in_flight",
    "confirmation_required",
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

/// Effective scope of one fresh grant decision, handed to the handler with
/// the call (for example `tenant:A`). The handler must bind its backend work
/// to this scope, not to state captured at discovery time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    pub scopes: Vec<String>,
}

/// Why the current grant does not admit a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The grant does not cover this operation or resource.
    PermissionDenied,
    /// The grant changed (for example was revoked) since discovery.
    GrantStale,
    /// The requested entity does not exist in the caller's scope.
    NotFound,
}

impl Refusal {
    /// The spec error code (`spec/errors.json`) surfaced to the program.
    pub fn code(self) -> &'static str {
        match self {
            Refusal::PermissionDenied => "permission_denied",
            Refusal::GrantStale => "grant_stale",
            Refusal::NotFound => "not_found",
        }
    }
}

/// The authenticated session grant a run executes under, fixed when the run
/// starts. Every grant decision for a call of the run is made for this grant
/// ([`Handler::authorize`] receives it) and its scope is intersected with
/// `scopes`, so two sessions sharing a handler never share decisions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grant {
    /// Authenticated session identity the run belongs to.
    pub session: String,
    /// Grant revision the session held when the run started.
    pub revision: String,
    /// Scopes the grant covers; an empty grant admits nothing.
    pub scopes: Vec<String>,
}

/// Per-call limits handed to the integrator: exactly what was reserved, the
/// scope the grant decision for this call admitted, and the identity of the
/// grant that decision was made under (session and revision), so backend
/// work can be bound to (or re-checked against) exactly that grant.
pub struct CallContext {
    /// Covers queueing and all backend work for this call.
    pub deadline: Instant,
    pub max_rows: u64,
    pub max_bytes: u64,
    pub scope: Scope,
    /// [`Grant::session`] of the run whose grant admitted this call.
    pub session: String,
    /// [`Grant::revision`] the admitting decision was made under.
    pub grant_revision: String,
}

pub struct Output {
    pub value: Value,
    /// Rows the handler read to produce `value`.
    pub rows: u64,
    /// Backend bytes the handler read to produce `value`, including data it
    /// discarded (for example a paginator's lookahead row). The call is
    /// charged the larger of this and the encoded size of `value`.
    pub bytes_read: u64,
}

/// What is known about backend work after a failure.
pub enum Settlement {
    /// The work has completed or never started; `rows` were read and
    /// `bytes` of backend data were consumed (usage beyond the reservation
    /// is charged as overrun).
    Done { rows: u64, bytes: u64 },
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
    /// Fresh grant decision for one call of a run under `grant`, made after
    /// input validation while the call holds the run's in-flight slot and
    /// before any budget is reserved. Must reflect that session's current
    /// grant (revocations included), not the grant at discovery, and should
    /// return by `deadline` (the call's deadline; a late decision is
    /// refused). The returned scope is intersected with `grant.scopes`; an
    /// empty intersection denies. A panic is treated as `PermissionDenied`
    /// (fail-closed).
    fn authorize(
        &self,
        grant: &Grant,
        operation: &str,
        arguments: &Canon,
        deadline: Instant,
    ) -> Result<Scope, Refusal>;

    fn call(
        &self,
        operation: &str,
        arguments: &Canon,
        ctx: &CallContext,
    ) -> Result<Output, HandlerError>;
}

/// Whether a broker run admits read operations only, or also staged write
/// actions inside an atomic write transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionMode {
    ReadOnly,
    StagedWrite { max_mutations: u32 },
}

#[derive(Debug, Default, Clone)]
pub struct Stats {
    /// Admitted dispatches (counted at dispatch, including failures).
    pub calls: u64,
    /// Admitted staged mutation dispatches (zero in ReadOnly mode).
    pub mutations: u64,
    pub rows: u64,
    pub bytes: u64,
    pub refused: u64,
    /// Set to `true` in `StagedWrite` mode whenever any call is refused or
    /// returns an error; prevents commit even if the guest catches the throw.
    pub tainted: bool,
    /// First refusal code that tainted a `StagedWrite` run.
    pub first_refusal: Option<String>,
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
    /// Whether this segment matches, and the comparison cost (key bytes
    /// compared when the lengths agree).
    fn matches(&self, seg: &Seg<'_>) -> (bool, u64) {
        match (self, seg) {
            (Pat::Item, Seg::Item) => (true, 1),
            (Pat::Key(k), Seg::Key(h)) if k.len() == h.len() => (k == h, 1 + k.len() as u64),
            _ => (false, 1),
        }
    }
}

/// Incremental typed-pattern matcher over a traversal. For every depth it
/// keeps the declared patterns whose prefix matches the path so far, so each
/// edge is compared once (charged by the key bytes compared) instead of
/// re-comparing every ancestor key at every leaf. Live sets are one flat
/// vector with per-depth offsets (at most depth x patterns entries).
struct Matcher<'n> {
    numeric: &'n [(Vec<Pat>, Grammar)],
    live: Vec<usize>,
    /// Start of each depth's live range in `live`; `frames[0]` is the root.
    frames: Vec<usize>,
}

impl<'n> Matcher<'n> {
    fn new(numeric: &'n [(Vec<Pat>, Grammar)]) -> Self {
        Self {
            numeric,
            live: (0..numeric.len()).collect(),
            frames: vec![0],
        }
    }

    fn depth(&self) -> usize {
        self.frames.len() - 1
    }

    /// Descend along one edge.
    fn push(&mut self, seg: Seg<'_>, meter: &mut Meter) -> Result<(), Stop> {
        let d = self.depth();
        let (start, end) = (self.frames[d], self.live.len());
        self.frames.push(end);
        for i in start..end {
            let idx = self.live[i];
            let (hit, cost) = match self.numeric[idx].0.get(d) {
                Some(p) => p.matches(&seg),
                None => (false, 1),
            };
            meter.charge(cost)?;
            if hit {
                self.live.push(idx);
            }
        }
        Ok(())
    }

    /// Return along the last edge.
    fn pop(&mut self) {
        if self.frames.len() > 1
            && let Some(start) = self.frames.pop()
        {
            self.live.truncate(start);
        }
    }

    /// Grammar declared exactly at the current path, if any.
    fn declared(&self, meter: &mut Meter) -> Result<Option<Grammar>, Stop> {
        let d = self.depth();
        for &idx in &self.live[self.frames[d]..] {
            meter.charge(1)?;
            let (p, g) = &self.numeric[idx];
            if p.len() == d {
                return Ok(Some(*g));
            }
        }
        Ok(None)
    }
}

struct Op {
    /// Grammar patterns relative to `arguments`.
    input_numeric: Vec<(Vec<Pat>, Grammar)>,
    output_numeric: Vec<(Vec<Pat>, Grammar)>,
    input: Value,
    output: Value,
    max_rows: u64,
    max_bytes: u64,
    timeout: Duration,
    is_mutation: bool,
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
    /// Calls without completion evidence and without a guaranteed stop.
    forever: usize,
    /// A result overran its byte reservation by an unknown amount: no
    /// further byte spending is admitted for this run.
    bytes_closed: bool,
    stats: Stats,
}

struct Shared {
    sandbox_secret: Vec<u8>,
    host_secret: Vec<u8>,
    ops: BTreeMap<String, Op>,
    mode: ExecutionMode,
    grant: Grant,
    run_deadline: Instant,
    state: Mutex<State>,
    /// Signalled whenever a call of this run settles.
    idle: Condvar,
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

/// Operations admitted inside a composed staged-write run: every read
/// operation plus every action marked `staged: true`.
pub fn staged_write_ops(m: &Manifest) -> Vec<&blitz_manifest::Operation> {
    m.operations
        .iter()
        .filter(|o| o.kind == Kind::Read || o.is_staged_action())
        .collect()
}

/// Validate a raw JSON arguments payload against one manifest operation's
/// strict ingress rules, numeric grammar, and JSON Schema under one bounded
/// work allowance and deadline.
pub fn validate_operation_input(
    op: &blitz_manifest::Operation,
    raw_args_json: &[u8],
    deadline: Instant,
) -> Result<Canon, &'static str> {
    if !blitz_manifest::literal_star_pointers(op).is_empty() {
        return Err("runtime_unavailable");
    }
    let raw = parse(raw_args_json).map_err(|e| e.code)?;
    if !matches!(raw, Raw::Obj(_)) {
        return Err("arguments_not_object");
    }
    let numeric = patterns(&op.numeric, "/input");
    let mut meter = Meter::new(MAX_INPUT_WORK, Some(deadline));
    let canon = check_input(&raw, &numeric, &mut meter)?;
    if Instant::now() >= deadline {
        return Err("deadline_exceeded");
    }
    let as_json = to_json(&canon);
    let schema = instance::validate_metered(&op.input, &as_json, &mut meter);
    drop(as_json);
    match schema {
        Ok(()) => Ok(canon),
        Err(instance::Error::Stopped(stop)) => Err(stop_code(stop)),
        Err(instance::Error::Invalid(_)) => Err("invalid_argument"),
    }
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

/// Compile the manifest's numeric pointers under `prefix` into typed
/// patterns relative to it: `*` matches array items only.
fn patterns(
    numeric: &BTreeMap<String, blitz_manifest::Grammar>,
    prefix: &str,
) -> Vec<(Vec<Pat>, Grammar)> {
    numeric
        .iter()
        .filter_map(|(k, g)| {
            let rest = k.strip_prefix(prefix)?;
            if !(rest.is_empty() || rest.starts_with('/')) {
                return None;
            }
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
        .collect()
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

/// Drop a value of unknown depth without recursion (deep values would
/// overflow the stack). Children are consumed in place from their own
/// buffers; the only extra memory is one iterator per level of the current
/// path (no width-sized worklist). A container's last child is a tail step:
/// its exhausted parent iterator (and buffer) is released before descending,
/// so a chain of single-element containers holds O(1) iterators. A value
/// already known to be within [`MAX_RESULT_DEPTH`] is dropped normally
/// instead.
fn drop_iteratively(v: Value) {
    drop_iteratively_peak(v);
}

/// [`drop_iteratively`], returning the largest number of iterators held at
/// once.
fn drop_iteratively_peak(v: Value) -> usize {
    enum It {
        Arr(std::vec::IntoIter<Value>),
        Obj(serde_json::map::IntoIter),
    }
    fn open(v: Value) -> Option<It> {
        match v {
            Value::Array(a) => Some(It::Arr(a.into_iter())),
            Value::Object(o) => Some(It::Obj(o.into_iter())),
            _ => None,
        }
    }
    let mut stack: Vec<It> = open(v).into_iter().collect();
    let mut peak = stack.len();
    while let Some(top) = stack.last_mut() {
        let (next, exhausted) = match top {
            It::Arr(i) => (i.next(), i.len() == 0),
            It::Obj(i) => (i.next().map(|(_, y)| y), i.len() == 0),
        };
        if exhausted {
            // Last child taken (or none left): release the parent first.
            stack.pop();
        }
        if let Some(x) = next {
            stack.extend(open(x));
            peak = peak.max(stack.len());
        }
    }
    peak
}

impl Broker {
    /// Serve the read operations of `manifest` for one run under `grant`.
    /// Refuses (`InvalidInput`) a manifest with an ambiguous literal-`*`
    /// grammar declaration.
    #[expect(
        clippy::too_many_arguments,
        reason = "each argument is an independent per-run input"
    )]
    pub fn start(
        path: &Path,
        secrets: Secrets,
        manifest: &Manifest,
        budget: RunBudget,
        run_deadline: Instant,
        handler: Arc<dyn Handler>,
        grant: Grant,
        capacity: Arc<Capacity>,
    ) -> std::io::Result<Self> {
        Self::start_with_mode(
            path,
            secrets,
            manifest,
            ExecutionMode::ReadOnly,
            budget,
            run_deadline,
            handler,
            grant,
            capacity,
        )
    }

    /// Serve either read-only operations or staged-write operations of
    /// `manifest` for one run under `grant`.
    #[expect(
        clippy::too_many_arguments,
        reason = "each argument is an independent per-run input"
    )]
    pub fn start_with_mode(
        path: &Path,
        secrets: Secrets,
        manifest: &Manifest,
        mode: ExecutionMode,
        budget: RunBudget,
        run_deadline: Instant,
        handler: Arc<dyn Handler>,
        grant: Grant,
        capacity: Arc<Capacity>,
    ) -> std::io::Result<Self> {
        let selected = match mode {
            ExecutionMode::ReadOnly => read_ops(manifest),
            ExecutionMode::StagedWrite { .. } => staged_write_ops(manifest),
        };
        // A grammar behind a literal `*` key would compile as an array
        // wildcard and never apply to that key: refuse to serve it.
        if selected
            .iter()
            .any(|o| !blitz_manifest::literal_star_pointers(o).is_empty())
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "ambiguous_literal_star",
            ));
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let ops = selected
            .into_iter()
            .map(|o| {
                let op = Op {
                    input_numeric: patterns(&o.numeric, "/input"),
                    output_numeric: patterns(&o.numeric, "/output"),
                    input: o.input.clone(),
                    output: o.output.clone(),
                    max_rows: o.budgets.max_rows,
                    max_bytes: o.budgets.max_bytes,
                    timeout: Duration::from_millis(o.budgets.timeout_ms),
                    is_mutation: o.is_staged_action(),
                };
                (o.name.clone(), op)
            })
            .collect();
        let shared = Arc::new(Shared {
            sandbox_secret: secrets.sandbox,
            host_secret: secrets.host,
            ops,
            mode,
            grant,
            run_deadline,
            state: Mutex::new(State {
                closed: false,
                seen: HashSet::new(),
                budget,
                outstanding: 0,
                pending: Vec::new(),
                unsettled: 0,
                forever: 0,
                bytes_closed: false,
                stats: Stats::default(),
            }),
            idle: Condvar::new(),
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
///
/// The wall clock is sampled before the monotonic clock: a pause between the
/// two samples then makes `wall` earlier relative to `now`, which can only
/// move the expiry earlier, never later.
fn wall_ms(deadline: Instant) -> u64 {
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let now = Instant::now();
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

/// Depth bound computed iteratively (no recursion over handler data) with
/// one child iterator per open level: memory is at most `max` iterators,
/// independent of the value's width.
fn depth_within(v: &Value, max: usize) -> bool {
    enum It<'a> {
        Arr(std::slice::Iter<'a, Value>),
        Obj(serde_json::map::Values<'a>),
    }
    fn open(x: &Value) -> Option<It<'_>> {
        match x {
            Value::Array(a) => Some(It::Arr(a.iter())),
            Value::Object(o) => Some(It::Obj(o.values())),
            _ => None,
        }
    }
    if max == 0 {
        return false;
    }
    let mut stack: Vec<It<'_>> = Vec::with_capacity(max.min(MAX_RESULT_DEPTH));
    stack.extend(open(v));
    while let Some(top) = stack.last_mut() {
        let next = match top {
            It::Arr(i) => i.next(),
            It::Obj(i) => i.next(),
        };
        match next {
            None => {
                stack.pop();
            }
            // A child of the container at depth `stack.len()`.
            Some(_) if stack.len() + 1 > max => return false,
            Some(x) => stack.extend(open(x)),
        }
    }
    true
}

/// `-?(0|[1-9][0-9]*)(\.[0-9]+)?`
fn is_decimal(s: &str) -> bool {
    let u = s.strip_prefix('-').unwrap_or(s);
    let (i, f) = u.split_once('.').map_or((u, None), |(i, f)| (i, Some(f)));
    !i.is_empty()
        && i.bytes().all(|b| b.is_ascii_digit())
        && (i == "0" || !i.starts_with('0'))
        && f.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
}

fn grammar_ok(g: &Grammar, x: &Value) -> bool {
    match g {
        Grammar::Int53 => x.is_null() || x.as_i64().is_some_and(|i| i.unsigned_abs() < (1 << 53)),
        Grammar::DecimalString => match x {
            Value::Null => true,
            Value::String(s) => is_decimal(s),
            _ => false,
        },
        Grammar::IdString => x.is_null() || x.as_str().is_some_and(|s| s.len() <= 128),
        Grammar::ProtocolNumber => false,
    }
}

/// Check every value at a declared `/output` pointer against its grammar.
/// Segments are typed: a manifest `*` matches array items only, never an
/// object key spelled `*`. The caller bounds depth first (`depth_within`,
/// at most [`MAX_RESULT_DEPTH`]), so recursion is bounded; patterns are
/// matched incrementally per edge and all work is charged to `meter`.
fn output_grammar_ok(
    v: &Value,
    numeric: &[(Vec<Pat>, Grammar)],
    meter: &mut Meter,
) -> Result<bool, Stop> {
    fn walk(x: &Value, m: &mut Matcher<'_>, meter: &mut Meter) -> Result<bool, Stop> {
        meter.charge(1)?;
        if let Some(g) = m.declared(meter)? {
            return Ok(grammar_ok(&g, x));
        }
        match x {
            // A number without a declared grammar is never released.
            Value::Number(_) => Ok(false),
            Value::Array(a) => {
                for y in a {
                    m.push(Seg::Item, meter)?;
                    let ok = walk(y, m, meter);
                    m.pop();
                    if !ok? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Value::Object(o) => {
                for (k, y) in o {
                    m.push(Seg::Key(k), meter)?;
                    let ok = walk(y, m, meter);
                    m.pop();
                    if !ok? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(true),
        }
    }
    walk(v, &mut Matcher::new(numeric), meter)
}

/// Trusted input grammar check: converts parsed `arguments` to canonical
/// form. Segments are typed (a manifest `*` matches array items only, never
/// an object key), patterns are matched incrementally per edge (no per-leaf
/// re-comparison of ancestor keys, no per-child path strings), and every
/// node and compared key byte is charged to the request's [`Meter`], which
/// also checks the operation deadline. Recursion is bounded by the parser's
/// depth limit. Rejection codes match the core's ingress grammar.
struct InputCheck<'n, 'm> {
    matcher: Matcher<'n>,
    meter: &'m mut Meter,
}

fn stop_code(s: Stop) -> &'static str {
    match s {
        Stop::Work => "invalid_argument",
        Stop::Deadline => "deadline_exceeded",
    }
}

impl InputCheck<'_, '_> {
    /// A grammar-declared pointer holds only a value of the grammar's type
    /// (or null): a boolean, array or object there is refused, whatever
    /// alternatives the schema permits.
    fn undeclared_here(&mut self) -> Result<(), &'static str> {
        match self.matcher.declared(self.meter).map_err(stop_code)? {
            None => Ok(()),
            Some(_) => Err("invalid_argument"),
        }
    }

    fn walk(&mut self, v: &Raw) -> Result<Canon, &'static str> {
        self.meter.charge(1).map_err(stop_code)?;
        if matches!(v, Raw::Bool(_) | Raw::Arr(_) | Raw::Obj(_)) {
            self.undeclared_here()?;
        }
        Ok(match v {
            Raw::Null => Canon::Null,
            Raw::Bool(b) => Canon::Bool(*b),
            Raw::Num(token) => match self.matcher.declared(self.meter).map_err(stop_code)? {
                None => return Err("undeclared_number"),
                Some(Grammar::DecimalString | Grammar::IdString) => {
                    return Err("number_for_string_field");
                }
                Some(Grammar::ProtocolNumber) => return Err("protocol_number_not_digestible"),
                Some(Grammar::Int53) => {
                    let u = token.strip_prefix('-').unwrap_or(token);
                    if u.is_empty()
                        || !u.bytes().all(|b| b.is_ascii_digit())
                        || (u != "0" && u.starts_with('0'))
                    {
                        return Err("not_int53");
                    }
                    if token == "-0" {
                        return Err("negative_zero");
                    }
                    let magnitude: u64 = u.parse().unwrap_or(u64::MAX);
                    if magnitude >= 1 << 53 {
                        return Err("int53_out_of_range");
                    }
                    Canon::Int(token.parse().unwrap_or_default())
                }
            },
            Raw::Str(text) => {
                match self.matcher.declared(self.meter).map_err(stop_code)? {
                    Some(Grammar::DecimalString) if !is_decimal(text) => {
                        return Err("not_decimal_string");
                    }
                    Some(Grammar::IdString) if text.len() > 128 => return Err("id_too_long"),
                    Some(Grammar::Int53) => return Err("string_for_number_field"),
                    _ => {}
                }
                Canon::Str(text.clone())
            }
            Raw::Arr(items) => {
                let mut out = Vec::with_capacity(items.len());
                for x in items {
                    self.matcher
                        .push(Seg::Item, self.meter)
                        .map_err(stop_code)?;
                    let c = self.walk(x);
                    self.matcher.pop();
                    out.push(c?);
                }
                Canon::Arr(out)
            }
            Raw::Obj(map) => {
                let mut out = BTreeMap::new();
                for (k, x) in map {
                    self.matcher
                        .push(Seg::Key(k), self.meter)
                        .map_err(stop_code)?;
                    let c = self.walk(x);
                    self.matcher.pop();
                    out.insert(k.clone(), c?);
                }
                Canon::Obj(out)
            }
        })
    }
}

/// Grammar-check `v` under `meter` (whose remaining allowance and deadline
/// carry on into schema validation).
fn check_input(
    v: &Raw,
    numeric: &[(Vec<Pat>, Grammar)],
    meter: &mut Meter,
) -> Result<Canon, &'static str> {
    InputCheck {
        matcher: Matcher::new(numeric),
        meter,
    }
    .walk(v)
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

fn note_refusal(st: &mut State, mode: ExecutionMode, code: &str) {
    st.stats.refused += 1;
    if matches!(mode, ExecutionMode::StagedWrite { .. }) {
        st.stats.tainted = true;
        if st.stats.first_refusal.is_none() {
            st.stats.first_refusal = Some(code.to_owned());
        }
    }
}

fn serve(call: u64, body: &[u8], accepted: Instant, shared: &Shared) -> (Value, Instant) {
    let early = (accepted + READ_DEADLINE).min(shared.run_deadline);
    // Retire the authenticated call id before any other outcome.
    {
        let Ok(mut st) = shared.state.lock() else {
            return (json!({"error": "runtime_unavailable"}), early);
        };
        if st.seen.contains(&call) {
            note_refusal(&mut st, shared.mode, "call_id_reuse");
            return (json!({"error": "call_id_reuse"}), early);
        }
        if st.seen.len() >= MAX_CALL_IDS {
            st.closed = true;
            note_refusal(&mut st, shared.mode, "capacity");
            return (json!({"error": "capacity"}), early);
        }
        st.seen.insert(call);
    }
    let refuse = |code: &str, deadline: Instant| {
        if let Ok(mut s) = shared.state.lock() {
            note_refusal(&mut s, shared.mode, code);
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
    if Instant::now() >= op_deadline {
        return refuse("deadline_exceeded", op_deadline);
    }
    // Grammar applies to `arguments` only, borrowed from the parsed tree.
    // Grammar matching and schema validation share one work allowance and
    // the call deadline.
    let mut meter = Meter::new(MAX_INPUT_WORK, Some(op_deadline));
    let arguments = match raw.get("arguments") {
        None => Canon::Null,
        Some(a) => match check_input(a, &op.input_numeric, &mut meter) {
            Ok(c) => c,
            Err(code) => return refuse(code, op_deadline),
        },
    };
    if Instant::now() >= op_deadline {
        return refuse("deadline_exceeded", op_deadline);
    }
    let as_json = to_json(&arguments);
    let schema = instance::validate_metered(&op.input, &as_json, &mut meter);
    // Depth is bounded by the parser (`MAX_DEPTH`): an ordinary drop.
    drop(as_json);
    match schema {
        Ok(()) => {}
        Err(instance::Error::Stopped(stop)) => return refuse(stop_code(stop), op_deadline),
        Err(instance::Error::Invalid(_)) => return refuse("invalid_argument", op_deadline),
    }
    if Instant::now() >= op_deadline {
        return refuse("deadline_exceeded", op_deadline);
    }
    // Admission eligibility before any grant lookup: the run is open, its
    // budget can admit a call, and this call holds the run's in-flight slot
    // (`outstanding`), so at most one lookup per run occupies capacity.
    {
        let Ok(mut st) = shared.state.lock() else {
            return (json!({"error": "runtime_unavailable"}), op_deadline);
        };
        // Cheap refusal before waiting for capacity.
        if st.budget.remaining().0 == 0 {
            note_refusal(&mut st, shared.mode, "budget_exhausted");
            return (json!({"error": "budget_exhausted"}), op_deadline);
        }
        // One call of the run at a time (see `MAX_RUN_INFLIGHT`): wait for
        // the previous one to settle, within this call's own deadline.
        loop {
            sweep_run(&mut st);
            if st.closed || Instant::now() >= op_deadline {
                note_refusal(&mut st, shared.mode, "deadline_exceeded");
                return (json!({"error": "deadline_exceeded"}), op_deadline);
            }
            if st.outstanding < MAX_RUN_INFLIGHT {
                break;
            }
            // Refuse at once when waiting cannot help: work without a
            // guaranteed stop never settles, and pending work alone that
            // stops only after this call's deadline outlasts the wait.
            let in_handler = st.outstanding.saturating_sub(st.pending.len() + st.forever);
            let pending_outlasts = in_handler == 0
                && st
                    .pending
                    .iter()
                    .min()
                    .is_some_and(|until| *until >= op_deadline);
            if st.forever > 0 || pending_outlasts {
                note_refusal(&mut st, shared.mode, "capacity");
                return (json!({"error": "capacity"}), op_deadline);
            }
            let wait = op_deadline
                .saturating_duration_since(Instant::now())
                .min(INFLIGHT_POLL);
            st = match shared.idle.wait_timeout(st, wait) {
                Ok((g, _)) => g,
                Err(_) => return (json!({"error": "runtime_unavailable"}), op_deadline),
            };
        }
        let (calls_left, rows_left, bytes_left) = st.budget.remaining();
        if calls_left == 0 || rows_left == 0 || bytes_left == 0 || st.bytes_closed {
            note_refusal(&mut st, shared.mode, "budget_exhausted");
            return (json!({"error": "budget_exhausted"}), op_deadline);
        }
        // The slot: released below on every refusal, or settled after
        // dispatch.
        st.outstanding += 1;
    }
    // Gives the slot back on a refusal before dispatch.
    let release = |code: &str| {
        if let Ok(mut st) = shared.state.lock() {
            st.outstanding -= 1;
            note_refusal(&mut st, shared.mode, code);
            shared.idle.notify_all();
        }
        (json!({"error": code}), op_deadline)
    };
    // A fresh grant decision for this call under the run's session grant,
    // bounded by the call deadline, before any reservation. A panicking
    // authorizer denies (fail-closed).
    let grant = &shared.grant;
    if grant.scopes.is_empty() {
        return release(Refusal::PermissionDenied.code());
    }
    let mut scope = match catch_unwind(AssertUnwindSafe(|| {
        shared
            .handler
            .authorize(grant, operation, &arguments, op_deadline)
    })) {
        Ok(Ok(scope)) => scope,
        Ok(Err(r)) => return release(r.code()),
        Err(_) => return release(Refusal::PermissionDenied.code()),
    };
    if Instant::now() >= op_deadline {
        return release("deadline_exceeded");
    }
    // The decision never exceeds the session's grant.
    scope.scopes.retain(|s| grant.scopes.contains(s));
    if scope.scopes.is_empty() {
        return release(Refusal::PermissionDenied.code());
    }
    let (reservation, rows, bytes) = {
        let Ok(mut st) = shared.state.lock() else {
            // The slot stays held: this run is never published.
            return (json!({"error": "runtime_unavailable"}), op_deadline);
        };
        let refuse_held = |st: &mut State, code: &str| {
            st.outstanding -= 1;
            note_refusal(st, shared.mode, code);
            shared.idle.notify_all();
            (json!({"error": code}), op_deadline)
        };
        // The deadline is re-checked here, under the accounting lock and
        // together with `closed`: a call that expired during authorization
        // releases its slot and never reaches dispatch.
        if st.closed || Instant::now() >= op_deadline {
            return refuse_held(&mut st, "deadline_exceeded");
        }
        if op.is_mutation
            && let ExecutionMode::StagedWrite { max_mutations } = shared.mode
            && st.stats.mutations >= u64::from(max_mutations)
        {
            return refuse_held(&mut st, "budget_exhausted");
        }
        let (calls_left, rows_left, bytes_left) = st.budget.remaining();
        let rows = op.max_rows.min(rows_left);
        let bytes = if st.bytes_closed {
            0
        } else {
            op.max_bytes.min(bytes_left).min(MAX_PAYLOAD)
        };
        if calls_left == 0 || rows == 0 || bytes == 0 {
            return refuse_held(&mut st, "budget_exhausted");
        }
        match st.budget.dispatch(rows, bytes) {
            Ok(r) => {
                st.stats.calls += 1;
                if op.is_mutation {
                    st.stats.mutations += 1;
                }
                (r, rows, bytes)
            }
            Err(_) => return refuse_held(&mut st, "budget_exhausted"),
        }
    };
    let ctx = CallContext {
        deadline: op_deadline,
        max_rows: rows,
        max_bytes: bytes,
        scope,
        session: grant.session.clone(),
        grant_revision: grant.revision.clone(),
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
            let read = out.bytes_read;
            let refused = if late {
                Some("deadline_exceeded")
            } else if used_rows > rows
                || read > bytes
                || !depth_within(&out.value, MAX_RESULT_DEPTH)
            {
                Some("result_too_large")
            } else {
                None
            };
            // Every successful result whose size is not known exactly
            // closes byte spending for the run once settled (its true size
            // may exceed what is charged).
            let mut overrun = refused.is_some();
            let (used_bytes, checked) = match refused {
                // Unknown size: at least the whole byte reservation (or the
                // reported backend bytes) stays charged. The depth is not
                // known to be bounded here.
                Some(code) => {
                    drop_iteratively(out.value);
                    (bytes.max(read), Checked::Refuse(code))
                }
                None => match encoded_size(&out.value, bytes) {
                    // Only a lower bound is known: charge the whole
                    // reservation (the bound never exceeds it by more than
                    // one encoder write) and close byte spending. The depth
                    // is bounded, so an ordinary drop is safe.
                    Err(at_least) => {
                        overrun = true;
                        drop(out.value);
                        (
                            bytes.max(at_least).max(read),
                            Checked::Refuse("result_too_large"),
                        )
                    }
                    Ok(size) => {
                        // Backend bytes read but discarded are charged too.
                        let mut meter = Meter::new(MAX_OUTPUT_WORK, Some(op_deadline));
                        let verdict = output_grammar_ok(&out.value, &op.output_numeric, &mut meter)
                            .and_then(|ok| {
                                if !ok {
                                    return Ok(false);
                                }
                                match instance::validate_metered(&op.output, &out.value, &mut meter)
                                {
                                    Ok(()) => Ok(true),
                                    Err(instance::Error::Invalid(_)) => Ok(false),
                                    Err(instance::Error::Stopped(stop)) => Err(stop),
                                }
                            });
                        let checked = match verdict {
                            Ok(true) => Checked::Release(out.value),
                            Ok(false) | Err(Stop::Work) => Checked::Refuse("backend_error"),
                            Err(Stop::Deadline) => Checked::Refuse("deadline_exceeded"),
                        };
                        (size.max(read), checked)
                    }
                },
            };
            // A value is released only after its usage is settled; a
            // poisoned lock or a refused settlement withholds it and leaves
            // the call unresolved, so the run is never published.
            let settled = match shared.state.lock() {
                Ok(mut st) => {
                    if overrun {
                        st.bytes_closed = true;
                    }
                    match st.budget.settle(reservation, used_rows, used_bytes) {
                        Ok((r, b)) => {
                            st.stats.rows = st.stats.rows.saturating_add(r);
                            st.stats.bytes = st.stats.bytes.saturating_add(b);
                            st.outstanding -= 1;
                            shared.idle.notify_all();
                            true
                        }
                        Err(_) => {
                            st.unsettled += 1;
                            st.forever += 1;
                            false
                        }
                    }
                }
                Err(_) => false,
            };
            match checked {
                Checked::Release(v) if settled => (json!({"value": v}), op_deadline),
                Checked::Release(_) => {
                    if let Ok(mut st) = shared.state.lock() {
                        note_refusal(&mut st, shared.mode, "runtime_unavailable");
                    }
                    (json!({"error": "runtime_unavailable"}), op_deadline)
                }
                Checked::Refuse(code) => {
                    if let Ok(mut st) = shared.state.lock() {
                        note_refusal(&mut st, shared.mode, code);
                    }
                    (json!({"error": code}), op_deadline)
                }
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
                    Settlement::Done { rows: r, bytes: b } => st.budget.settle(reservation, r, b),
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
                    Settlement::Done { .. } if charged.is_ok() => {
                        st.outstanding -= 1;
                        shared.idle.notify_all();
                    }
                    // Outstanding until the guaranteed stop.
                    Settlement::PendingUntil(until) => st.pending.push(until),
                    // Outstanding forever: this run is never published.
                    _ => st.forever += 1,
                }
            }
            let code = if HANDLER_CODES.contains(&e.code.as_str()) {
                e.code.as_str()
            } else {
                "backend_error"
            };
            if let Ok(mut st) = shared.state.lock() {
                note_refusal(&mut st, shared.mode, code);
            }
            (json!({"error": code}), op_deadline)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out_ok(v: &Value, numeric: &[(Vec<Pat>, Grammar)]) -> bool {
        output_grammar_ok(v, numeric, &mut Meter::unlimited()).unwrap()
    }

    fn check_input(
        v: &Raw,
        numeric: &[(Vec<Pat>, Grammar)],
        deadline: Instant,
        limit: u64,
    ) -> Result<Canon, &'static str> {
        super::check_input(v, numeric, &mut Meter::new(limit, Some(deadline)))
    }

    #[test]
    fn wildcard_matches_array_items_only() {
        let numeric = vec![(vec![Pat::Item], Grammar::Int53)];
        assert!(out_ok(&json!([1, 2, null]), &numeric));
        assert!(!out_ok(&json!([1.5]), &numeric));
        // A literal `*` key is not an array item: its number is undeclared.
        assert!(!out_ok(&json!({"*": 5}), &numeric));
        assert!(out_ok(&json!({"*": "x"}), &numeric));
        let keyed = vec![(
            vec![Pat::Key("items".into()), Pat::Item, Pat::Key("n".into())],
            Grammar::Int53,
        )];
        assert!(out_ok(&json!({"items": [{"n": 1}, {"n": 2}]}), &keyed));
        assert!(!out_ok(&json!({"items": {"*": {"n": 1}}}), &keyed));
    }

    fn input(v: Value) -> Raw {
        parse(v.to_string().as_bytes()).unwrap()
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[test]
    fn input_wildcard_matches_array_items_only() {
        let numeric = patterns(
            &BTreeMap::from([("/input/ids/*".into(), blitz_manifest::Grammar::Int53)]),
            "/input",
        );
        let ok = check_input(
            &input(json!({"ids": [1, 2]})),
            &numeric,
            far(),
            MAX_INPUT_WORK,
        );
        assert_eq!(
            ok,
            Ok(Canon::Obj(BTreeMap::from([(
                "ids".into(),
                Canon::Arr(vec![Canon::Int(1), Canon::Int(2)])
            )])))
        );
        // Numeric-looking or `*` object keys are not array items.
        for v in [json!({"ids": {"0": 1}}), json!({"ids": {"*": 1}})] {
            assert_eq!(
                check_input(&input(v), &numeric, far(), MAX_INPUT_WORK),
                Err("undeclared_number")
            );
        }
        // Escaped key segments still match literally.
        let keyed = patterns(
            &BTreeMap::from([("/input/a~1b/*".into(), blitz_manifest::Grammar::Int53)]),
            "/input",
        );
        assert!(check_input(&input(json!({"a/b": [3]})), &keyed, far(), MAX_INPUT_WORK).is_ok());
        assert_eq!(
            check_input(
                &input(json!({"a/b": {"0": 3}})),
                &keyed,
                far(),
                MAX_INPUT_WORK
            ),
            Err("undeclared_number")
        );
    }

    #[test]
    fn input_grammar_codes_match_core() {
        let numeric = patterns(
            &BTreeMap::from([
                ("/input/n".into(), blitz_manifest::Grammar::Int53),
                ("/input/d".into(), blitz_manifest::Grammar::DecimalString),
                ("/input/i".into(), blitz_manifest::Grammar::IdString),
            ]),
            "/input",
        );
        let check = |body: &str| {
            check_input(
                &parse(body.as_bytes()).unwrap(),
                &numeric,
                far(),
                MAX_INPUT_WORK,
            )
        };
        assert_eq!(
            check(r#"{"n": 9007199254740991}"#),
            Ok(Canon::Obj(BTreeMap::from([(
                "n".into(),
                Canon::Int(9007199254740991)
            )])))
        );
        assert_eq!(
            check(r#"{"n": 9007199254740992}"#),
            Err("int53_out_of_range")
        );
        assert_eq!(check(r#"{"n": -0}"#), Err("negative_zero"));
        assert_eq!(check(r#"{"n": 1.5}"#), Err("not_int53"));
        assert_eq!(check(r#"{"n": "1"}"#), Err("string_for_number_field"));
        assert_eq!(check(r#"{"d": 1}"#), Err("number_for_string_field"));
        assert_eq!(check(r#"{"d": "01"}"#), Err("not_decimal_string"));
        assert!(check(r#"{"d": "-1.25"}"#).is_ok());
        assert_eq!(
            check(&format!(r#"{{"i": "{}"}}"#, "x".repeat(129))),
            Err("id_too_long")
        );
        assert_eq!(check(r#"{"x": 1}"#), Err("undeclared_number"));
        // A grammar-declared pointer holds only the grammar's type (or
        // null), whatever alternatives its schema permits.
        for body in [
            r#"{"d": true}"#,
            r#"{"d": ["1"]}"#,
            r#"{"d": {"a": "1"}}"#,
            r#"{"n": false}"#,
            r#"{"i": {}}"#,
        ] {
            assert_eq!(check(body), Err("invalid_argument"), "{body}");
        }
        assert!(check(r#"{"d": null, "n": null, "x": true}"#).is_ok());
    }

    #[test]
    fn long_ancestor_keys_are_compared_once_per_edge() {
        // A pattern with a long key matching a long ancestor key: the key is
        // compared (and charged) once on the edge, not once per leaf.
        let key = "k".repeat(100_000);
        let numeric = patterns(
            &BTreeMap::from([(format!("/input/{key}/*"), blitz_manifest::Grammar::IdString)]),
            "/input",
        );
        let v = json!({ key.clone(): vec![""; 10_000] });
        let mut meter = Meter::new(MAX_INPUT_WORK, Some(far()));
        assert!(super::check_input(&input(v), &numeric, &mut meter).is_ok());
        // One key comparison (~100k) plus a few units per item, not
        // 10,000 x 100k.
        assert!(meter.used() < 200_000, "{}", meter.used());
        // The same through the output checker.
        let v = json!({ key: vec!["x"; 10_000] });
        let mut meter = Meter::unlimited();
        assert_eq!(output_grammar_ok(&v, &numeric, &mut meter), Ok(true));
        assert!(meter.used() < 200_000, "{}", meter.used());
    }

    #[test]
    fn deep_values_are_checked_and_dropped_with_bounded_stacks() {
        let mut v = json!(1);
        for _ in 0..200_000 {
            v = Value::Array(vec![v]);
        }
        assert!(!depth_within(&v, MAX_RESULT_DEPTH));
        drop_iteratively(v);
        let wide = json!(vec![json!({"a": [1]}); 100_000]);
        assert!(depth_within(&wide, 4));
        assert!(!depth_within(&wide, 3));
        assert!(depth_within(&json!(1), 1));
        assert!(!depth_within(&json!(1), 0));
        drop_iteratively(wide);
    }

    #[test]
    fn single_child_chains_drop_with_constant_iterators() {
        // Every container's only child is a tail step: exhausted parents
        // are released before descending.
        let mut v = json!(1);
        for i in 0..100_000 {
            v = if i % 2 == 0 {
                Value::Array(vec![v])
            } else {
                // Built directly: `json!` would serialize `v` recursively.
                Value::Object(serde_json::Map::from_iter([("k".to_owned(), v)]))
            };
        }
        assert_eq!(drop_iteratively_peak(v), 1);
        // A non-last child keeps its parent: one iterator per open level.
        let v = json!([[[1, 2], 3], 4]);
        assert_eq!(drop_iteratively_peak(v), 3);
    }

    #[test]
    fn input_validation_work_is_bounded() {
        // Many children under a long key: the work is per node and per
        // pattern segment, independent of the key's length.
        let key = "k".repeat(100_000);
        let v = json!({ key.clone(): vec![""; 10_000] });
        let numeric = patterns(
            &BTreeMap::from([("/input/x/*".into(), blitz_manifest::Grammar::Int53)]),
            "/input",
        );
        let started = Instant::now();
        assert!(check_input(&input(v.clone()), &numeric, far(), MAX_INPUT_WORK).is_ok());
        assert!(started.elapsed() < Duration::from_secs(1));
        // Exceeding the work allowance refuses.
        assert_eq!(
            check_input(&input(v.clone()), &numeric, far(), 1000),
            Err("invalid_argument")
        );
        // The deadline is checked during the traversal.
        assert_eq!(
            check_input(&input(v), &numeric, Instant::now(), MAX_INPUT_WORK),
            Err("deadline_exceeded")
        );
    }

    #[test]
    fn wall_expiry_is_never_later_than_the_deadline() {
        let before = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let at = wall_ms(Instant::now() + Duration::from_millis(1000));
        let after = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        assert!(
            at <= after + 1000 && at + 50 >= before + 1000,
            "{before} {at} {after}"
        );
    }

    #[test]
    fn encoded_size_stops_at_the_cap() {
        let v = json!({"a": "x".repeat(100)});
        let exact = v.to_string().len() as u64;
        assert_eq!(encoded_size(&v, exact), Ok(exact));
        assert!(encoded_size(&v, exact - 1).is_err());
    }
}

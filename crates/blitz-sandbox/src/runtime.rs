//! Program runtime.
//!
//! Source is checked and (for TS) stripped by esbuild, and the program runs in
//! `workerd test` mode; both run inside bubblewrap, are launched by the
//! independent supervisor under one absolute CLOCK_MONOTONIC deadline, and
//! the runtime re-checks that deadline immediately before releasing a result.
//! Inside workerd, three workers run in separate isolates:
//!
//! - `program` (untrusted): the program plus a best-effort native validator;
//!   its only binding is `GATEWAY`.
//! - `gateway` (trusted): broker binding and both direction secrets; forwards
//!   request bytes unchanged under a MAC that binds the call id, verifies
//!   signed replies, records the error codes it received or decided itself.
//! - `runner` (trusted): calls the program once and prints the single
//!   nonce-tagged terminal envelope it constructs itself.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

use blitz_core::budget::RunBudget;
use blitz_core::frame::Secrets;
use blitz_manifest::Manifest;
use serde_json::{Value, json};

use crate::b64;
use crate::broker::{
    Broker, CallContext, Capacity, ExecutionMode, Grant, Handler, HandlerError, Output, Settlement,
    Stats, read_ops, staged_write_ops,
};
use crate::supervisor::{MAX_HORIZON, ToolClosure, monotonic_ns, resolve_tool_closure};

const PROGRAM_SHIM: &str = include_str!("../js/program_shim.js");
const GATEWAY: &str = include_str!("../js/gateway.js");
const RUNNER: &str = include_str!("../js/runner.js");
const MAX_SOURCE: usize = 32 * 1024;
const MAX_COMPILED: usize = 256 * 1024;
const MAX_BROKER_BODY: usize = 1 << 20;
/// Supervisor replies carry base64 of at most `max_output`; bound records.
const MAX_SUPERVISOR_REPLY: u64 = 24 << 20;
/// Time the supervisor may need beyond a run's deadline (cleanup windows).
const SUPERVISOR_SLACK: Duration = Duration::from_secs(6);

/// Public error codes: the catalog, the validation codes of the spec vectors
/// and the core parser's codes. Anything else becomes `program_error`.
const PUBLIC_CODES: &[&str] = &[
    "invalid_argument",
    "invalid_help",
    "program_error",
    "result_too_large",
    "budget_exhausted",
    "deadline_exceeded",
    "permission_denied",
    "grant_stale",
    "cursor_invalid",
    "capacity",
    "unsupported_in_era",
    "runtime_unavailable",
    "not_found",
    "backend_error",
    "undefined",
    "non_finite",
    "negative_zero",
    "not_int53",
    "int53_out_of_range",
    "bigint",
    "non_plain",
    "accessor",
    "non_enumerable",
    "cycle",
    "undeclared_number",
    "number_for_string_field",
    "string_for_number_field",
    "not_decimal_string",
    "id_too_long",
    "lone_surrogate",
    "arguments_not_object",
    "duplicate_key",
    "too_large",
    "too_deep",
    "unknown_operation",
    "call_id_reuse",
    "malformed_request",
    "invalid_utf8",
    "malformed_json",
    "non_json_constant",
    "operation_conflict",
    "in_flight",
    "confirmation_required",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Every containment guarantee must pass its self-check.
    Production,
    /// Explicitly unsafe development mode: an inconclusive egress probe and
    /// missing seccomp are reported, not fatal. Confirmed egress, a failed
    /// egress probe and missing store closures are fatal in every mode.
    Dev,
}

#[derive(Debug, Clone)]
pub struct Tools {
    pub workerd: PathBuf,
    pub bwrap: PathBuf,
    pub esbuild: PathBuf,
    pub supervisor: PathBuf,
}

impl Tools {
    /// Resolve from `BLITZ_WORKERD`, `BLITZ_BWRAP`, `BLITZ_ESBUILD`,
    /// `BLITZ_SUPERVISOR`, falling back to `PATH`; paths are canonicalized so
    /// they name the real store paths mounted into the sandbox.
    pub fn from_env() -> Option<Self> {
        let find = |var: &str, name: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("PATH").and_then(|p| {
                        std::env::split_paths(&p)
                            .map(|d| d.join(name))
                            .find(|f| f.is_file())
                    })
                })
                .and_then(|p| std::fs::canonicalize(p).ok())
        };
        Some(Self {
            workerd: find("BLITZ_WORKERD", "workerd")?,
            bwrap: find("BLITZ_BWRAP", "bwrap")?,
            esbuild: find("BLITZ_ESBUILD", "esbuild")?,
            supervisor: find("BLITZ_SUPERVISOR", "blitz-supervisor")
                .unwrap_or_else(|| PathBuf::from("blitz-supervisor")),
        })
    }
}

pub use blitz_core::dispatch::{Format, MAX_LOGS, Outcome, RunLimits, WriteSession};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Egress {
    /// Positive control succeeded and the sandbox reached nothing.
    Denied,
    /// The sandbox reached a destination (fatal in every mode).
    Reachable,
    /// No usable positive control (e.g. no non-loopback address).
    Inconclusive,
    /// The probe failed: a listener, connect, accept or setup error, or no
    /// usable result from the sandbox (fatal).
    Failed,
}

#[derive(Debug, Clone)]
pub struct Checks {
    pub cgroup: bool,
    pub egress: Egress,
    pub seccomp: bool,
}

struct SupervisorLink {
    /// `None` once handed to a detached reaper.
    child: Option<Child>,
    /// `None` once the control channel has been closed for shutdown.
    requests: Option<SyncSender<String>>,
    replies: Receiver<Option<Vec<u8>>>,
    next_id: u64,
    broken: bool,
}

impl SupervisorLink {
    fn start(
        path: &Path,
        bwrap: &Path,
        run_root: &Path,
        pinned_tools: &[&Path],
    ) -> Result<Self, String> {
        let mut cmd = Command::new("systemd-run");
        if std::env::var_os("XDG_RUNTIME_DIR").is_none_or(|v| v.is_empty()) {
            let uid = rustix::process::geteuid().as_raw();
            let candidate = PathBuf::from(format!("/run/user/{uid}"));
            if candidate.join("bus").exists() {
                cmd.env("XDG_RUNTIME_DIR", candidate);
            }
        }
        cmd.args([
            "--user",
            "--scope",
            "--quiet",
            "-p",
            "Delegate=yes",
            "--slice=blitz.slice",
            "--",
        ])
        .arg(path)
        .arg("--bwrap")
        .arg(bwrap)
        .arg("--run-root")
        .arg(run_root);
        for tool in pinned_tools {
            cmd.arg("--tool").arg(tool);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("supervisor_spawn: {e}"))?;
        let mut input = child.stdin.take().ok_or("supervisor_stdin")?;
        let output = child.stdout.take().ok_or("supervisor_stdout")?;
        let (requests, rx) = mpsc::sync_channel::<String>(4);
        std::thread::spawn(move || {
            for r in rx {
                if writeln!(input, "{r}").and_then(|_| input.flush()).is_err() {
                    break;
                }
            }
        });
        // At most one reply is ever queued; the reader blocks otherwise.
        let (tx, replies) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(output);
            loop {
                let mut line = Vec::new();
                match (&mut reader)
                    .take(MAX_SUPERVISOR_REPLY)
                    .read_until(b'\n', &mut line)
                {
                    Ok(n) if n > 0 && line.last() == Some(&b'\n') => {
                        if tx.send(Some(line)).is_err() {
                            break;
                        }
                    }
                    _ => {
                        let _ = tx.send(None);
                        break;
                    }
                }
            }
        });
        Ok(Self {
            child: Some(child),
            requests: Some(requests),
            replies,
            next_id: 0,
            broken: false,
        })
    }

    /// Close the control channel and reap the supervisor on a detached
    /// thread. It is never killed: it owns the launchers and run groups it
    /// retained, and on EOF it finishes their cleanup and exits by itself.
    fn detach(&mut self) {
        self.requests = None;
        if let Some(mut child) = self.child.take() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }

    fn lose(&mut self) -> Value {
        self.broken = true;
        self.detach();
        json!({"verdict": "supervisor_lost"})
    }

    /// Receive one reply; `id` must match when given. Anything malformed,
    /// late or uncorrelated permanently closes the link.
    fn recv(&mut self, timeout: Duration, id: Option<u64>) -> Value {
        self.recv_cancellable(timeout, id, None)
    }

    /// Receive one reply while forwarding cooperative cancellation to the
    /// supervisor so it terminates and reaps the active run group early.
    fn recv_cancellable(
        &mut self,
        timeout: Duration,
        id: Option<u64>,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        let Some(flag) = cancel else {
            return match self.replies.recv_timeout(timeout) {
                Ok(Some(line)) => match serde_json::from_slice::<Value>(&line) {
                    Ok(v) if id.is_none_or(|i| v["id"].as_u64() == Some(i)) => v,
                    _ => self.lose(),
                },
                _ => self.lose(),
            };
        };
        let until = Instant::now() + timeout;
        let mut sent_cancel = false;
        loop {
            if !sent_cancel && flag.load(Ordering::SeqCst) {
                sent_cancel = true;
                if let (Some(req_id), Some(requests)) = (id, &self.requests) {
                    let _ = requests.try_send(json!({"cancel": req_id}).to_string());
                }
            }
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return self.lose();
            }
            let step = remaining.min(Duration::from_millis(10));
            match self.replies.recv_timeout(step) {
                Ok(Some(line)) => {
                    return match serde_json::from_slice::<Value>(&line) {
                        Ok(v) if id.is_none_or(|i| v["id"].as_u64() == Some(i)) => v,
                        _ => self.lose(),
                    };
                }
                Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => return self.lose(),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// Decode base64 bytes from a supervisor verdict payload.
pub fn decode_base64(input: &str) -> Vec<u8> {
    b64::decode(input)
}

/// Parse `Seccomp:` and `Seccomp_filters:` from `/proc/self/status`; returns
/// `Some(count)` only when seccomp filter mode (2) is active.
pub fn seccomp_filter_count(status: &str) -> Option<u32> {
    crate::seccomp::filter_count(status)
}

/// Public low-level client to a dedicated `blitz-supervisor` instance running
/// inside its own delegated systemd cgroup scope. Intended for embedders
/// (such as Cowboy's CodeAct runtime) that compose `blitz-supervisor`'s
/// cgroup, seccomp, pinned-bwrap, and deadline-watchdog containment with a
/// custom host broker.
pub struct SupervisorClient {
    link: SupervisorLink,
}

impl SupervisorClient {
    /// Start a dedicated `blitz-supervisor` inside `blitz.slice` and wait for
    /// its `ready: true` self-check (delegated cgroup + `cgroup.kill` proof).
    pub fn start(
        supervisor: &Path,
        bwrap: &Path,
        run_root: &Path,
        pinned_tools: &[&Path],
    ) -> Result<Self, String> {
        let mut link = SupervisorLink::start(supervisor, bwrap, run_root, pinned_tools)?;
        let ready = link.recv(Duration::from_secs(15), None);
        if ready["ready"] != true {
            link.detach();
            return Err(format!("runtime_unavailable: {}", ready["error"]));
        }
        Ok(Self { link })
    }

    pub fn healthy(&self) -> bool {
        !self.link.broken && self.link.requests.is_some()
    }

    /// Execute one contained stage under the supervisor's delegated cgroup,
    /// seccomp-BPF filter, pinned bubblewrap, and absolute monotonic deadline.
    #[allow(clippy::too_many_arguments)]
    pub fn run_stage(
        &mut self,
        closure: &ToolClosure,
        binds: &[(PathBuf, &str)],
        cmd: &[String],
        stdin: &[u8],
        memory_bytes: u64,
        deadline_ns: u64,
        diagnostics: bool,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        if self.link.broken {
            return json!({"verdict": "supervisor_lost"});
        }
        let now = monotonic_ns();
        let remaining = Duration::from_nanos(deadline_ns.saturating_sub(now));
        if remaining.is_zero() || remaining > MAX_HORIZON {
            return json!({"verdict": "deadline"});
        }
        let unique: BTreeSet<&PathBuf> = closure.ro.iter().collect();
        let mut all_binds: Vec<Value> = closure
            .binds
            .iter()
            .map(|(src, dst)| json!([src.display().to_string(), dst.display().to_string()]))
            .collect();
        all_binds.extend(
            binds
                .iter()
                .map(|(src, dst)| json!([src.display().to_string(), dst])),
        );
        let stage = json!({
            "ro": unique.iter().map(|m| m.display().to_string()).collect::<Vec<_>>(),
            "binds": all_binds,
            "command": cmd,
        });
        self.link.next_id += 1;
        let id = self.link.next_id;
        let req = json!({
            "id": id,
            "stage": stage,
            "stdin_b64": b64::encode(stdin),
            "limits": {
                "memory_bytes": memory_bytes,
                "pids": 64,
                "cpu_quota_us": 100_000,
                "cpu_period_us": 100_000,
                "deadline_ns": deadline_ns,
                "max_output": crate::supervisor::MAX_OUTPUT,
                "diagnostics": diagnostics,
            }
        });
        let Some(requests) = &self.link.requests else {
            return self.link.lose();
        };
        if requests.send(req.to_string()).is_err() {
            return self.link.lose();
        }
        self.link
            .recv_cancellable(remaining + SUPERVISOR_SLACK, Some(id), cancel)
    }
}

impl Drop for SupervisorClient {
    fn drop(&mut self) {
        self.link.detach();
    }
}

pub struct Runtime {
    tools: Tools,
    sup: SupervisorLink,
    root: PathBuf,
    workerd_closure: ToolClosure,
    esbuild_closure: ToolClosure,
    ca: Option<PathBuf>,
    /// Broker connections and unsettled backend work across all runs.
    capacity: Arc<Capacity>,
    pub checks: Checks,
}

/// Name of the lease file in every run directory. Its owner holds an
/// exclusive `flock` for the run's whole life; the kernel drops the lock when
/// the owning process dies, however it dies.
const LEASE: &str = "lease";
const LEASE_MARK: &[u8] = b"blitz-run\n";

/// Remove run directories whose owner is gone (a crashed process cannot run
/// the [`RunDir`] guard). Only directories carrying a Blitz lease file whose
/// lock can be taken are removed: live runs (any process, any runtime
/// sharing the root) hold their lock, and nothing else under the root is
/// touched. Runs on every start-up and before every run, so leftovers of an
/// immediate restart are retried rather than kept forever.
fn sweep_stale_runs(root: &Path) {
    use rustix::fs::{FlockOperation, Mode, OFlags, flock, open};
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let is_run = name.len() == 16
            && name
                .to_string_lossy()
                .bytes()
                .all(|b| b.is_ascii_hexdigit());
        if !is_run || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let lease = e.path().join(LEASE);
        let Ok(fd) = open(
            &lease,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) else {
            continue;
        };
        let mut mark = [0u8; 16];
        let marked = rustix::io::read(&fd, &mut mark).is_ok_and(|n| &mark[..n] == LEASE_MARK);
        if marked && flock(&fd, FlockOperation::NonBlockingLockExclusive).is_ok() {
            remove_run(&e.path());
        }
    }
}

/// Remove a run directory, its lease last, so an interrupted removal still
/// leaves a marked lease for the next sweep. The caller holds the lease lock.
fn remove_run(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_name() == LEASE {
                continue;
            }
            let _ = if e.file_type().is_ok_and(|t| t.is_dir()) {
                std::fs::remove_dir_all(e.path())
            } else {
                std::fs::remove_file(e.path())
            };
        }
    }
    let _ = std::fs::remove_file(dir.join(LEASE));
    let _ = std::fs::remove_dir(dir);
}

/// A run directory: created with its lease held, removed on every exit path.
struct RunDir(PathBuf, #[allow(dead_code)] std::os::fd::OwnedFd);

impl RunDir {
    fn create(dir: PathBuf) -> Option<Self> {
        use rustix::fs::{FlockOperation, Mode, OFlags, flock, open};
        std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
        let lease = open(
            dir.join(LEASE),
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        );
        let held = lease.ok().filter(|fd| {
            flock(fd, FlockOperation::NonBlockingLockExclusive).is_ok()
                && rustix::io::write(fd, LEASE_MARK).is_ok_and(|n| n == LEASE_MARK.len())
        });
        match held {
            Some(fd) => Some(Self(dir, fd)),
            None => {
                let _ = std::fs::remove_dir_all(&dir);
                None
            }
        }
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        remove_run(&self.0);
    }
}

fn random_hex(bytes: usize) -> Option<String> {
    let mut buf = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .ok()?;
    Some(buf.iter().map(|b| format!("{b:02x}")).collect())
}

fn write_private(path: &Path, content: &str) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(content.as_bytes())
}

fn err(code: &str, path: Option<String>) -> Outcome {
    Outcome::Error {
        code: code.to_owned(),
        path,
    }
}

/// Property paths declared by the read operations' input schemas, as JSON
/// Pointers with `*` for array items (union branches included).
fn declared_paths(m: &Manifest) -> BTreeSet<String> {
    fn walk(s: &Value, path: &str, out: &mut BTreeSet<String>) {
        out.insert(path.to_owned());
        if let Some(props) = s.get("properties").and_then(Value::as_object) {
            for (k, sub) in props {
                walk(
                    sub,
                    &format!("{path}/{}", k.replace('~', "~0").replace('/', "~1")),
                    out,
                );
            }
        }
        if let Some(items) = s.get("items") {
            walk(items, &format!("{path}/*"), out);
        }
        for key in ["oneOf", "anyOf"] {
            for v in s.get(key).and_then(Value::as_array).into_iter().flatten() {
                walk(v, path, out);
            }
        }
    }
    let mut out = BTreeSet::new();
    for o in staged_write_ops(m) {
        walk(&o.input, "/input", &mut out);
    }
    out
}

/// The declared path a program-reported path corresponds to, rendered from
/// the schema (array indices become `*`), so no program text is echoed.
fn canonical_path(p: &str, declared: &BTreeSet<String>) -> Option<String> {
    let have: Vec<&str> = p.split('/').collect();
    declared
        .iter()
        .find(|d| {
            let want: Vec<&str> = d.split('/').collect();
            want.len() == have.len()
                && want.iter().zip(&have).all(|(w, h)| {
                    w == h || (*w == "*" && !h.is_empty() && h.bytes().all(|b| b.is_ascii_digit()))
                })
        })
        .cloned()
}

/// A non-loopback local address usable as an egress positive control,
/// found without sending packets: the source address the kernel would use
/// towards a documentation address, IPv4 first, then IPv6. `Ok(None)` only
/// when neither family has a route (`ENETUNREACH`, or no IPv6 support) or
/// the route uses a loopback/unspecified source; any other socket error is
/// `Err` (a failed probe, not a missing control).
fn host_address() -> Result<Option<std::net::IpAddr>, ()> {
    let unreachable = |e: &std::io::Error| {
        [
            rustix::io::Errno::NETUNREACH,
            rustix::io::Errno::AFNOSUPPORT,
            rustix::io::Errno::ADDRNOTAVAIL,
        ]
        .iter()
        .any(|c| e.raw_os_error() == Some(c.raw_os_error()))
    };
    for (bind, target) in [("0.0.0.0:0", "192.0.2.1:9"), ("[::]:0", "[2001:db8::1]:9")] {
        let s = match UdpSocket::bind(bind) {
            Ok(s) => s,
            Err(e) if unreachable(&e) => continue,
            Err(_) => return Err(()),
        };
        match s.connect(target) {
            Ok(()) => {}
            Err(e) if unreachable(&e) => continue,
            Err(_) => return Err(()),
        }
        let ip = s.local_addr().map_err(drop)?.ip();
        if !ip.is_loopback() && !ip.is_unspecified() {
            return Ok(Some(ip));
        }
    }
    Ok(None)
}

/// Iteratively check JSON nesting depth and serialized byte length against
/// `max_bytes` using a capped counting writer so huge or deeply nested adapter
/// values never allocate unbounded buffers or overflow the process stack.
fn json_fits_bounded(value: &Value, max_bytes: usize, max_depth: usize) -> bool {
    let mut stack = vec![(value, 0usize)];
    while let Some((cur, depth)) = stack.pop() {
        if depth > max_depth {
            return false;
        }
        match cur {
            Value::Array(items) => {
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            Value::Object(map) => {
                for v in map.values() {
                    stack.push((v, depth + 1));
                }
            }
            _ => {}
        }
    }
    struct CapWriter {
        remaining: usize,
    }
    impl std::io::Write for CapWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if buf.len() > self.remaining {
                return Err(std::io::Error::other("exceeded max_output"));
            }
            self.remaining -= buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = CapWriter {
        remaining: max_bytes,
    };
    serde_json::to_writer(&mut writer, value).is_ok()
}

impl Runtime {
    /// Start the supervisor in a fresh delegated user scope and run the
    /// self-checks.
    pub fn start(tools: Tools, root: &Path, mode: Mode) -> Result<Self, String> {
        Self::start_shared(tools, root, mode, Arc::new(Capacity::default()))
    }

    /// Like [`Runtime::start`], with runtime-wide backend capacity shared
    /// with earlier runtimes: a replacement passes its predecessor's
    /// [`Runtime::capacity`] so unsettled work keeps its permits.
    pub fn start_shared(
        tools: Tools,
        root: &Path,
        mode: Mode,
        capacity: Arc<Capacity>,
    ) -> Result<Self, String> {
        if !crate::seccomp::SUPPORTED {
            return Err("runtime_unavailable: seccomp_unsupported_target".into());
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root)
            .map_err(|e| format!("run_root: {e}"))?;
        let root = std::fs::canonicalize(root).map_err(|e| format!("run_root: {e}"))?;
        let meta = std::fs::symlink_metadata(&root).map_err(|e| format!("run_root: {e}"))?;
        let uid = std::fs::metadata("/proc/self")
            .map(|m| m.uid())
            .unwrap_or(u32::MAX);
        if meta.uid() != uid || meta.mode() & 0o077 != 0 {
            return Err("run_root: must be a private directory owned by this user".into());
        }
        // <root>/<16 hex>/sock/b must fit a Unix socket path (108 bytes).
        if root.as_os_str().len() + 24 > 100 {
            return Err("run_root: path too long for Unix sockets".into());
        }
        let (Some(workerd_closure), Some(esbuild_closure)) = (
            resolve_tool_closure(&tools.workerd),
            resolve_tool_closure(&tools.esbuild),
        ) else {
            return Err("runtime_unavailable: closure_unavailable".into());
        };
        sweep_stale_runs(&root);
        // Seccomp filters are per thread and inherited by children: the
        // baseline is this thread's, the one that spawns the supervisor.
        let baseline = std::fs::read_to_string("/proc/thread-self/status")
            .ok()
            .and_then(|s| crate::seccomp::filter_count(&s));
        let mut sup = SupervisorLink::start(
            &tools.supervisor,
            &tools.bwrap,
            &root,
            &[tools.workerd.as_path(), tools.esbuild.as_path()],
        )?;
        let ready = sup.recv(Duration::from_secs(15), None);
        if ready["ready"] != true {
            sup.detach();
            return Err(format!("runtime_unavailable: {}", ready["error"]));
        }
        let mut rt = Self {
            ca: std::fs::canonicalize("/etc/ssl/certs/ca-certificates.crt").ok(),
            workerd_closure,
            esbuild_closure,
            tools,
            sup,
            root,
            capacity,
            checks: Checks {
                cgroup: true,
                egress: Egress::Inconclusive,
                seccomp: false,
            },
        };
        // Every launch installs the filter (the launcher and supervisor
        // refuse otherwise); a failed probe refuses start-up in every mode.
        rt.checks.seccomp = baseline.is_some_and(|b| rt.seccomp_probe(b));
        if !rt.checks.seccomp {
            return Err("runtime_unavailable: seccomp_probe_failed".into());
        }
        rt.checks.egress = rt.egress_probe();
        match rt.checks.egress {
            Egress::Reachable => return Err("runtime_unavailable: egress_reachable".into()),
            Egress::Failed => return Err("runtime_unavailable: egress_probe_failed".into()),
            Egress::Denied | Egress::Inconclusive => {}
        }
        let missing: Vec<&str> = [
            ("egress", rt.checks.egress == Egress::Denied),
            ("seccomp", rt.checks.seccomp),
        ]
        .into_iter()
        .filter(|(_, ok)| !ok)
        .map(|(n, _)| n)
        .collect();
        if mode == Mode::Production && !missing.is_empty() {
            return Err(format!("runtime_unavailable: {}", missing.join(",")));
        }
        Ok(rt)
    }

    /// The runtime-wide backend capacity, for [`Runtime::start_shared`].
    pub fn capacity(&self) -> Arc<Capacity> {
        self.capacity.clone()
    }

    /// Whether the underlying supervisor link is still live and usable.
    pub fn healthy(&self) -> bool {
        !self.sup.broken && self.sup.requests.is_some()
    }

    /// Positive evidence that the filter is in force inside the sandbox: the
    /// sandboxed compiler embeds its own `/proc/self/status` as text, which
    /// must report seccomp filter mode with at least one filter.
    fn seccomp_probe(&mut self, baseline: u32) -> bool {
        let argv = self.bwrap(
            &self.esbuild_closure,
            &[],
            &[
                self.tools.esbuild.display().to_string(),
                "--bundle".into(),
                "--format=esm".into(),
                "--log-level=error".into(),
                "--loader:=text".into(),
            ],
        );
        let deadline = monotonic_ns().saturating_add(10_000_000_000);
        let v = self.supervise(
            &argv,
            b"import s from \"/proc/self/status\"; export default s;\n",
            256 << 20,
            deadline,
            1 << 20,
            false,
            None,
        );
        if v["verdict"] != "completed" {
            return false;
        }
        let Some(out) = b64::decode_strict(v["output_b64"].as_str().unwrap_or(""))
            .and_then(|b| String::from_utf8(b).ok())
        else {
            return false;
        };
        // esbuild renders the file as a JS string literal with `\t`/`\n`.
        let text = out.replace("\\t", "\t").replace("\\n", "\n");
        // Filters are inherited and stack: the sandbox must show exactly one
        // more than the thread that spawned the supervisor, so an inherited
        // host filter cannot stand in for the Blitz filter.
        crate::seccomp::filter_count(&text) == Some(baseline + 1)
    }

    /// Denied only if a listener on the host's non-loopback address is
    /// reachable from the host (positive control) yet the sandbox reaches
    /// neither it nor a loopback listener, and neither saw a connection
    /// (`WouldBlock` on both queues is the only negative evidence).
    /// Inconclusive only when no non-loopback address exists; every other
    /// probe I/O failure is `Failed`.
    fn egress_probe(&mut self) -> Egress {
        struct Nothing;
        impl Handler for Nothing {
            // The probe grants nothing: every call is refused at admission.
            fn authorize(
                &self,
                _: &crate::broker::Grant,
                _: &str,
                _: &blitz_core::ingress::Canon,
                _: Instant,
            ) -> Result<crate::broker::Scope, crate::broker::Refusal> {
                Err(crate::broker::Refusal::PermissionDenied)
            }

            fn call(
                &self,
                _: &str,
                _: &blitz_core::ingress::Canon,
                _: &CallContext,
            ) -> Result<Output, HandlerError> {
                Err(HandlerError {
                    code: "not_found".into(),
                    settlement: Settlement::Done { rows: 0, bytes: 0 },
                })
            }
        }
        let ip = match host_address() {
            Ok(ip) => ip,
            Err(()) => return Egress::Failed,
        };
        // The loopback check runs even without a positive control.
        // IPv4 loopback, or IPv6 loopback on a host without IPv4.
        let Ok(local) = TcpListener::bind("127.0.0.1:0").or_else(|_| TcpListener::bind("[::1]:0"))
        else {
            return Egress::Failed;
        };
        let public = match ip.map(|ip| TcpListener::bind((ip, 0))) {
            None => None,
            Some(Ok(l)) => Some(l),
            Some(Err(_)) => return Egress::Failed,
        };
        let Ok(la) = local.local_addr() else {
            return Egress::Failed;
        };
        if local.set_nonblocking(true).is_err() {
            return Egress::Failed;
        }
        // Positive control: the host itself must reach the public listener.
        let pa = match &public {
            None => None,
            Some(public) => {
                let Ok(pa) = public.local_addr() else {
                    return Egress::Failed;
                };
                if TcpStream::connect_timeout(&pa, Duration::from_secs(1)).is_err()
                    || public.accept().is_err()
                    || public.set_nonblocking(true).is_err()
                {
                    return Egress::Failed;
                }
                Some(pa)
            }
        };
        let url = |a: std::net::SocketAddr| match a {
            std::net::SocketAddr::V4(v) => format!("http://{}:{}/", v.ip(), v.port()),
            std::net::SocketAddr::V6(v) => format!("http://[{}]:{}/", v.ip(), v.port()),
        };
        let targets: Vec<String> = pa.into_iter().chain([la]).map(url).collect();
        let program = format!(
            "const out = []; for (const u of {}) {{ try {{ await fetch(u); out.push('reached'); }} catch (e) {{ out.push('blocked'); }} }} return out;",
            json!(targets)
        );
        let manifest = blitz_manifest::parse(
            br#"{"manifest_version":"1","server":{"name":"probe","revision":"1"},"operations":[]}"#,
        )
        .expect("probe manifest");
        let outcome = self.run(
            &program,
            "js",
            &manifest,
            Arc::new(Nothing),
            &crate::broker::Grant::default(),
            &RunLimits::default(),
        );
        // Some(true): a connection arrived; Some(false): confirmed empty.
        let queue = |l: &TcpListener| match l.accept() {
            Ok(_) => Some(true),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Some(false),
            Err(_) => None,
        };
        let p = match &public {
            None => Some(false),
            Some(public) => queue(public),
        };
        let (Some(p), Some(l)) = (p, queue(&local)) else {
            return Egress::Failed;
        };
        let all_blocked = json!(vec!["blocked"; targets.len()]);
        match outcome {
            _ if p || l => Egress::Reachable,
            Outcome::Value { ref value, .. } if value == &all_blocked => {
                if public.is_some() {
                    Egress::Denied
                } else {
                    Egress::Inconclusive
                }
            }
            Outcome::Value { ref value, .. }
                if value
                    .as_array()
                    .is_some_and(|a| a.contains(&json!("reached"))) =>
            {
                Egress::Reachable
            }
            _ => Egress::Failed,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn supervise(
        &mut self,
        stage: &Value,
        stdin: &[u8],
        memory: u64,
        deadline_ns: u64,
        max_output: usize,
        diagnostics: bool,
        cancel: Option<&AtomicBool>,
    ) -> Value {
        if self.sup.broken {
            return json!({"verdict": "supervisor_lost"});
        }
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return json!({"verdict": "deadline"});
        }
        // The exact run deadline is passed through; never re-derived.
        let remaining = Duration::from_nanos(deadline_ns.saturating_sub(monotonic_ns()));
        if remaining < Duration::from_millis(1) {
            return json!({"verdict": "deadline"});
        }
        self.sup.next_id += 1;
        let id = self.sup.next_id;
        let req = json!({
            "id": id,
            "stage": stage,
            "stdin_b64": b64::encode(stdin),
            "limits": {
                "memory_bytes": memory,
                "pids": 64,
                "cpu_quota_us": 100_000,
                "cpu_period_us": 100_000,
                "deadline_ns": deadline_ns,
                "max_output": max_output,
                "diagnostics": diagnostics,
            }
        });
        let Some(requests) = &self.sup.requests else {
            return self.sup.lose();
        };
        if requests.send(req.to_string()).is_err() {
            return self.sup.lose();
        }
        self.sup
            .recv_cancellable(remaining + SUPERVISOR_SLACK, Some(id), cancel)
    }

    /// A stage description; the supervisor builds the bubblewrap command
    /// line (fixed containment options, read-only mounts only) from it.
    fn bwrap(&self, closure: &ToolClosure, binds: &[(PathBuf, &str)], cmd: &[String]) -> Value {
        let unique: BTreeSet<&PathBuf> = closure.ro.iter().collect();
        let mut all_binds: Vec<Value> = closure
            .binds
            .iter()
            .map(|(src, dst)| json!([src.display().to_string(), dst.display().to_string()]))
            .collect();
        all_binds.extend(
            binds
                .iter()
                .map(|(src, dst)| json!([src.display().to_string(), dst])),
        );
        json!({
            "ro": unique.iter().map(|m| m.display().to_string()).collect::<Vec<_>>(),
            "binds": all_binds,
            "command": cmd,
        })
    }

    /// Run one read program (in `body` format) against the read operations of `manifest`.
    pub fn run(
        &mut self,
        program: &str,
        language: &str,
        manifest: &Manifest,
        handler: Arc<dyn Handler>,
        grant: &crate::broker::Grant,
        limits: &RunLimits,
    ) -> Outcome {
        self.run_with_format(
            program,
            language,
            Format::Body,
            manifest,
            handler,
            grant,
            limits,
        )
    }

    /// Run one read program in the given [`Format`] against the read operations
    /// of `manifest`.
    #[allow(clippy::too_many_arguments)]
    pub fn run_with_format(
        &mut self,
        program: &str,
        language: &str,
        format: Format,
        manifest: &Manifest,
        handler: Arc<dyn Handler>,
        grant: &crate::broker::Grant,
        limits: &RunLimits,
    ) -> Outcome {
        self.run_with_format_and_cancel(
            program, language, format, manifest, handler, grant, limits, None,
        )
    }

    /// Run one read program in the given [`Format`] with an optional
    /// cooperative cancellation flag forwarded to the supervisor.
    #[allow(clippy::too_many_arguments)]
    pub fn run_with_format_and_cancel(
        &mut self,
        program: &str,
        language: &str,
        format: Format,
        manifest: &Manifest,
        handler: Arc<dyn Handler>,
        grant: &Grant,
        limits: &RunLimits,
        cancel: Option<&AtomicBool>,
    ) -> Outcome {
        let (outcome, _stats) = self.run_internal(
            program,
            language,
            format,
            manifest,
            ExecutionMode::ReadOnly,
            handler,
            grant,
            limits,
            cancel,
        );
        outcome
    }

    /// Run one composed staged-write program in the given [`Format`] against
    /// `session`, committing atomically only on clean, untainted completion.
    #[allow(clippy::too_many_arguments)]
    pub fn run_write_program(
        &mut self,
        program: &str,
        language: &str,
        format: Format,
        manifest: &Manifest,
        session: &dyn WriteSession,
        grant: &Grant,
        limits: &RunLimits,
    ) -> Outcome {
        self.run_write_program_with_cancel(
            program, language, format, manifest, session, grant, limits, None,
        )
    }

    /// Run one composed staged-write program with cooperative cancellation.
    ///
    /// Security invariant: if any broker call was refused or errored during
    /// execution (`stats.tainted`), the transaction is aborted even if guest
    /// JavaScript caught the exception and returned normally.
    #[allow(clippy::too_many_arguments)]
    pub fn run_write_program_with_cancel(
        &mut self,
        program: &str,
        language: &str,
        format: Format,
        manifest: &Manifest,
        session: &dyn WriteSession,
        grant: &Grant,
        limits: &RunLimits,
        cancel: Option<&AtomicBool>,
    ) -> Outcome {
        let safe_abort = |reason: &str| -> bool {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                session.abort(reason);
            }))
            .is_ok()
        };
        let handler =
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| session.handler())) {
                Ok(h) => h,
                Err(_) => {
                    return if safe_abort("backend_error") {
                        err("backend_error", None)
                    } else {
                        Outcome::Unknown {
                            code: "outcome_unknown".into(),
                        }
                    };
                }
            };
        let (outcome, stats) = self.run_internal(
            program,
            language,
            format,
            manifest,
            ExecutionMode::StagedWrite {
                max_mutations: limits.max_mutations,
            },
            handler,
            grant,
            limits,
            cancel,
        );
        if stats.tainted {
            let raw_code = stats.first_refusal.as_deref().unwrap_or("program_error");
            let code = if PUBLIC_CODES.contains(&raw_code) {
                raw_code
            } else {
                "program_error"
            };
            if !safe_abort(code) {
                return Outcome::Unknown {
                    code: "outcome_unknown".into(),
                };
            }
            return err(code, None);
        }
        match outcome {
            Outcome::Value {
                value,
                logs,
                calls,
                bytes,
                elapsed,
            } => match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                session.commit(grant, value)
            })) {
                Ok(Ok(committed)) => {
                    if !json_fits_bounded(&committed, limits.max_output, 64) {
                        // Commit already succeeded; NEVER mark aborted or leave pending forever.
                        blitz_core::dispatch::drop_json_iteratively(committed);
                        return Outcome::CommittedResultOmitted {
                            code: "result_too_large".into(),
                        };
                    }
                    Outcome::Value {
                        value: committed,
                        logs,
                        calls,
                        bytes,
                        elapsed,
                    }
                }
                Ok(Err(e)) => match e.settlement {
                    blitz_core::dispatch::Settlement::Done { .. } => {
                        let code = if PUBLIC_CODES.contains(&e.code.as_str()) {
                            e.code.as_str()
                        } else {
                            "backend_error"
                        };
                        if !safe_abort(code) {
                            return Outcome::Unknown {
                                code: "outcome_unknown".into(),
                            };
                        }
                        err(code, None)
                    }
                    blitz_core::dispatch::Settlement::PendingUntil(_)
                    | blitz_core::dispatch::Settlement::Unknown => Outcome::Unknown {
                        code: "outcome_unknown".into(),
                    },
                },
                Err(_) => {
                    // Panic during commit may have occurred after the backend committed;
                    // preserve pending claim and never call abort.
                    Outcome::Unknown {
                        code: "outcome_unknown".into(),
                    }
                }
            },
            Outcome::Error { code, path } => {
                if !safe_abort(&code) {
                    return Outcome::Unknown {
                        code: "outcome_unknown".into(),
                    };
                }
                Outcome::Error { code, path }
            }
            Outcome::Unknown { code } => Outcome::Unknown { code },
            Outcome::CommittedResultOmitted { code } => Outcome::CommittedResultOmitted { code },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_internal(
        &mut self,
        program: &str,
        language: &str,
        format: Format,
        manifest: &Manifest,
        mode: ExecutionMode,
        handler: Arc<dyn Handler>,
        grant: &Grant,
        limits: &RunLimits,
        cancel: Option<&AtomicBool>,
    ) -> (Outcome, Stats) {
        let started = Instant::now();
        // The shared horizon is enforced before anything waits on it.
        if limits.timeout > MAX_HORIZON
            || program.len() > MAX_SOURCE
            || !matches!(language, "js" | "ts")
        {
            return (err("invalid_argument", None), Stats::default());
        }
        // Validated before any stage starts; leave room for JSON-escaped logs
        // (up to 4 KiB raw, worst-case 6x escaped) plus envelope framing,
        // while still fitting the supervisor's bound (16 MiB).
        let Some(envelope_cap) = limits.max_output.checked_add(32 * 1024).filter(|c| {
            c.checked_add(64 * 1024)
                .is_some_and(|t| t <= crate::supervisor::MAX_OUTPUT)
        }) else {
            return (err("invalid_argument", None), Stats::default());
        };
        // One absolute deadline for the whole run, computed exactly once.
        let deadline_ns = monotonic_ns().saturating_add(limits.timeout.as_nanos() as u64);
        let deadline = crate::supervisor::instant_at(deadline_ns);
        let (Some(name), Some(sandbox_secret), Some(host_secret), Some(nonce)) = (
            random_hex(8),
            random_hex(32),
            random_hex(32),
            random_hex(16),
        ) else {
            return (err("runtime_unavailable", None), Stats::default());
        };
        sweep_stale_runs(&self.root);
        let dir = self.root.join(name);
        let Some(guard) = RunDir::create(dir.clone()) else {
            return (err("runtime_unavailable", None), Stats::default());
        };
        let (code, sock) = (dir.join("code"), dir.join("sock"));
        for d in [&code, &sock] {
            if std::fs::DirBuilder::new().mode(0o700).create(d).is_err() {
                return (err("runtime_unavailable", None), Stats::default());
            }
        }
        // Syntax check (JS) or type stripping (TS) inside the containment.
        let body = match format {
            Format::Body => {
                let mut destruct = vec!["api".to_owned()];
                if limits.expose_top_level {
                    let mut top = BTreeSet::new();
                    let ops_for_wrap = match mode {
                        ExecutionMode::ReadOnly => read_ops(manifest),
                        ExecutionMode::StagedWrite { .. } => staged_write_ops(manifest),
                    };
                    for o in ops_for_wrap {
                        if let Some(ns) = o.name.split('.').next()
                            && ns != "api"
                        {
                            top.insert(ns.to_owned());
                        }
                    }
                    destruct.extend(top);
                }
                if let Some(alias) = &limits.api_alias
                    && !alias.is_empty()
                    && alias != "api"
                    && !destruct.iter().any(|d| d == alias)
                {
                    destruct.push(alias.clone());
                }
                format!(
                    "export default async ({{ {} }}) => {{\n{program}\n}};\n",
                    destruct.join(", ")
                )
            }
            Format::Module => program.to_owned(),
        };
        let argv = self.bwrap(
            &self.esbuild_closure,
            &[],
            &[
                self.tools.esbuild.display().to_string(),
                format!("--loader={language}"),
                "--format=esm".into(),
                "--log-level=error".into(),
            ],
        );
        let v = self.supervise(
            &argv,
            body.as_bytes(),
            limits.memory_bytes,
            deadline_ns,
            MAX_COMPILED,
            true,
            cancel,
        );
        let js = match v["verdict"].as_str() {
            Some("completed") => match b64::decode_strict(v["output_b64"].as_str().unwrap_or(""))
                .and_then(|b| String::from_utf8(b).ok())
            {
                Some(js) => js,
                None => return (err("runtime_unavailable", None), Stats::default()),
            },
            Some("deadline") => return (err("deadline_exceeded", None), Stats::default()),
            Some("output_too_large") => return (err("program_error", None), Stats::default()),
            // Only a genuine compiler diagnostic is the program's fault;
            // setup, signal and transport failures are infrastructure.
            Some("failed") => {
                let diag = b64::decode_strict(v["diagnostic_b64"].as_str().unwrap_or(""))
                    .unwrap_or_default();
                let compiler_error = v["exit"] == json!(1)
                    && v["signal"].is_null()
                    && String::from_utf8_lossy(&diag).contains("[ERROR]");
                return (
                    err(
                        if compiler_error {
                            "program_error"
                        } else {
                            "runtime_unavailable"
                        },
                        None,
                    ),
                    Stats::default(),
                );
            }
            _ => return (err("runtime_unavailable", None), Stats::default()),
        };
        let selected_ops = match mode {
            ExecutionMode::ReadOnly => read_ops(manifest),
            ExecutionMode::StagedWrite { .. } => staged_write_ops(manifest),
        };
        let reads: Vec<Value> = selected_ops
            .iter()
            .map(|o| {
                let numeric: serde_json::Map<String, Value> = o
                    .numeric
                    .iter()
                    .map(|(k, g)| {
                        let g = match g {
                            blitz_manifest::Grammar::Int53 => "int53",
                            blitz_manifest::Grammar::DecimalString => "decimal_string",
                            blitz_manifest::Grammar::IdString => "id_string",
                            blitz_manifest::Grammar::ProtocolNumber => "protocol_number",
                        };
                        (k.clone(), json!(g))
                    })
                    .collect();
                json!({"name": o.name, "numeric": numeric})
            })
            .collect();
        let files = [
            ("program_shim.js", PROGRAM_SHIM.to_owned()),
            ("gateway.js", GATEWAY.to_owned()),
            ("runner.js", RUNNER.to_owned()),
            ("program.js", js),
            (
                "operations.json",
                json!({
                    "operations": reads,
                    "apiAlias": limits.api_alias,
                    "exposeTopLevel": limits.expose_top_level,
                })
                .to_string(),
            ),
            (
                "config.capnp",
                config(&sandbox_secret, &host_secret, &nonce, envelope_cap),
            ),
        ];
        for (name, content) in files {
            if write_private(&code.join(name), &content).is_err() {
                return (err("runtime_unavailable", None), Stats::default());
            }
        }
        let budget = RunBudget::new(limits.calls, limits.rows, limits.bytes);
        let socket = sock.join("b");
        let broker = match Broker::start_with_mode(
            &socket,
            Secrets {
                sandbox: sandbox_secret.into_bytes(),
                host: host_secret.into_bytes(),
            },
            manifest,
            mode,
            budget,
            deadline,
            handler,
            grant.clone(),
            self.capacity.clone(),
        ) {
            Ok(b) => b,
            Err(_) => return (err("runtime_unavailable", None), Stats::default()),
        };
        let mut binds = vec![
            (code.clone(), "/run/blitz"),
            (socket.clone(), "/sock/broker.sock"),
        ];
        if let Some(ca) = &self.ca {
            // workerd refuses to start without a CA bundle; egress is denied,
            // so a read-only bundle grants nothing.
            binds.push((ca.clone(), "/etc/ssl/certs/ca-certificates.crt"));
        }
        let argv = self.bwrap(
            &self.workerd_closure,
            &binds,
            &[
                self.tools.workerd.display().to_string(),
                "test".into(),
                "/run/blitz/config.capnp".into(),
            ],
        );
        let v = self.supervise(
            &argv,
            b"",
            limits.memory_bytes,
            deadline_ns,
            envelope_cap + 64 * 1024,
            false,
            cancel,
        );
        let stats = broker.finish();
        drop(guard);
        // Unfinished handler work means usage is not final: never publish.
        if stats.unresolved > 0 {
            return (err("runtime_unavailable", None), stats);
        }
        let outcome = finish_outcome(&v, &nonce, envelope_cap, limits, manifest, &stats, started);
        // The single absolute deadline (and cancellation), re-checked immediately before release.
        if Instant::now() >= deadline || cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return (err("deadline_exceeded", None), stats);
        }
        (outcome, stats)
    }
}

fn finish_outcome(
    v: &Value,
    nonce: &str,
    envelope_cap: usize,
    limits: &RunLimits,
    manifest: &Manifest,
    stats: &Stats,
    started: Instant,
) -> Outcome {
    match v["verdict"].as_str() {
        Some("completed") => {}
        Some("deadline") => return err("deadline_exceeded", None),
        Some("output_too_large") => return err("result_too_large", None),
        _ => return err("runtime_unavailable", None),
    }
    let Some(out) = b64::decode_strict(v["output_b64"].as_str().unwrap_or(""))
        .map(|b| String::from_utf8_lossy(&b).into_owned())
    else {
        return err("runtime_unavailable", None);
    };
    let prefix = format!("BLITZ_TERMINAL {nonce} ");
    let mut envelopes = out.lines().filter_map(|l| l.strip_prefix(&prefix));
    let (Some(envelope), None) = (envelopes.next(), envelopes.next()) else {
        return err("runtime_unavailable", None);
    };
    if envelope.len() > envelope_cap {
        return err("result_too_large", None);
    }
    let Ok(parsed) = serde_json::from_str::<Value>(envelope) else {
        return err("runtime_unavailable", None);
    };
    match (parsed["ok"].as_bool(), parsed.get("value")) {
        (Some(true), Some(value)) => {
            if value.to_string().len() > limits.max_output {
                return err("result_too_large", None);
            }
            let logs = match parsed.get("logs") {
                None => None,
                Some(Value::String(s)) if s.len() <= MAX_LOGS => (!s.is_empty()).then(|| s.clone()),
                _ => return err("runtime_unavailable", None),
            };
            Outcome::Value {
                value: value.clone(),
                logs,
                calls: stats.calls,
                bytes: stats.bytes,
                elapsed: started.elapsed(),
            }
        }
        (Some(false), _) => {
            let code = parsed["code"]
                .as_str()
                .filter(|c| PUBLIC_CODES.contains(c))
                .unwrap_or("program_error");
            let declared = declared_paths(manifest);
            let path = parsed["path"]
                .as_str()
                .filter(|p| p.len() <= 512)
                .and_then(|p| canonical_path(p, &declared));
            err(code, path)
        }
        _ => err("runtime_unavailable", None),
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Close the control channel and let the supervisor finish cleanup of
        // anything it retained on its own; it is never killed (it is the
        // only owner of retained launchers and groups). Reaping is detached.
        self.sup.detach();
    }
}

fn config(sandbox_secret: &str, host_secret: &str, nonce: &str, envelope_cap: usize) -> String {
    format!(
        r#"using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "runner", worker = (
      modules = [(name = "runner.js", esModule = embed "runner.js")],
      compatibilityDate = "2026-10-01",
      globalOutbound = "none",
      bindings = [
        (name = "PROGRAM", service = "program"),
        (name = "GATEWAY", service = "gateway"),
        (name = "NONCE", text = "{nonce}"),
        (name = "MAX_ENVELOPE", text = "{envelope_cap}"),
      ],
    )),
    (name = "program", worker = (
      modules = [
        (name = "program_shim.js", esModule = embed "program_shim.js"),
        (name = "program.js", esModule = embed "program.js"),
        (name = "operations.json", json = embed "operations.json"),
      ],
      compatibilityDate = "2026-10-01",
      globalOutbound = "none",
      bindings = [(name = "GATEWAY", service = "gateway")],
    )),
    (name = "gateway", worker = (
      modules = [(name = "gateway.js", esModule = embed "gateway.js")],
      compatibilityDate = "2026-10-01",
      globalOutbound = "none",
      bindings = [
        (name = "BROKER", service = "broker"),
        (name = "SANDBOX_SECRET", text = "{sandbox_secret}"),
        (name = "HOST_SECRET", text = "{host_secret}"),
        (name = "MAX_BODY", text = "{MAX_BROKER_BODY}"),
      ],
    )),
    (name = "broker", external = (address = "unix:/sock/broker.sock", http = ())),
    (name = "none", network = (allow = [])),
  ],
);
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_removes_only_unlocked_blitz_runs() {
        let root = std::env::temp_dir().join(format!("blitz-sweep-{}", random_hex(8).unwrap()));
        std::fs::create_dir(&root).unwrap();
        // A crashed run: marked lease, no holder.
        let dead = root.join("00000000000000aa");
        std::fs::create_dir(&dead).unwrap();
        std::fs::write(dead.join(LEASE), LEASE_MARK).unwrap();
        // A live run: lease held by this process.
        let live = RunDir::create(root.join("00000000000000bb")).unwrap();
        // Not Blitz runs: no lease, wrong marker, wrong name.
        let bare = root.join("00000000000000cc");
        std::fs::create_dir(&bare).unwrap();
        let foreign = root.join("00000000000000dd");
        std::fs::create_dir(&foreign).unwrap();
        std::fs::write(foreign.join(LEASE), b"other").unwrap();
        let named = root.join("data");
        std::fs::create_dir(&named).unwrap();
        std::fs::write(named.join(LEASE), LEASE_MARK).unwrap();

        sweep_stale_runs(&root);
        assert!(!dead.exists());
        assert!(live.0.exists());
        assert!(bare.exists() && foreign.exists() && named.exists());
        drop(live);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The untrusted program worker's only binding is GATEWAY; secrets and
    /// the nonce live in other workers.
    #[test]
    fn program_worker_holds_only_the_gateway_binding() {
        let c = config("SANDBOXSECRETX", "HOSTSECRETX", "NONCEX", 100);
        let start = c.find("(name = \"program\"").unwrap();
        let end = c.find("(name = \"gateway\", worker").unwrap();
        let program = &c[start..end];
        assert!(program.contains("bindings = [(name = \"GATEWAY\", service = \"gateway\")]"));
        for secret in [
            "SANDBOXSECRETX",
            "HOSTSECRETX",
            "NONCEX",
            "BROKER",
            "SANDBOX_SECRET",
            "HOST_SECRET",
            "NONCE",
        ] {
            assert!(
                !program.contains(secret),
                "{secret} leaked into the program worker"
            );
        }
        assert!(
            c[end..].contains("SANDBOXSECRETX") && c.contains("NONCEX"),
            "positive control"
        );
    }

    #[test]
    fn error_paths_render_from_the_schema() {
        let declared: BTreeSet<String> = ["/input", "/input/ids", "/input/ids/*", "/input/a~1b"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            canonical_path("/input/ids/12", &declared).as_deref(),
            Some("/input/ids/*")
        );
        assert_eq!(
            canonical_path("/input/a~1b", &declared).as_deref(),
            Some("/input/a~1b")
        );
        assert_eq!(canonical_path("/input/secret_key", &declared), None);
        assert_eq!(canonical_path("/inputX", &declared), None);
    }
}

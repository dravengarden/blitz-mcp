//! Broker endpoint for one run: HTTP/1.1 over a private Unix socket.
//!
//! Every request is size- and header-bounded, authenticated with the run's
//! sandbox-direction HMAC (constant-time), parsed once by the core's strict
//! parser, restricted to read operations, checked for call-id reuse,
//! validated against the operation's input schema, admitted against the run
//! budget and handed to the integrator's [`Handler`] with a deadline and row
//! and byte allowances. Results are validated against the output schema.
//! Every reply is signed with the host-direction secret and bound to its call.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blitz_core::budget::RunBudget;
use blitz_core::frame::{constant_time_eq, mac};
use blitz_core::ingress::{Canon, Grammar, Raw, apply_grammar, parse, to_json};
use blitz_manifest::{Kind, Manifest, instance};
use serde_json::{Value, json};

const MAX_REQUEST: usize = 1 << 20;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADER_LINES: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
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

/// Per-call limits handed to the integrator.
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

pub struct HandlerError {
    pub code: String,
    /// True only with evidence that no backend work remains (completed,
    /// rejected before dispatch, or backend expiry guaranteed). Unsettled
    /// failures keep the call's reservation held.
    pub settled: bool,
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
}

struct Op {
    numeric: BTreeMap<String, Grammar>,
    input: Value,
    output: Value,
    max_rows: u64,
    max_bytes: u64,
    timeout: Duration,
}

struct Shared {
    sandbox_secret: Vec<u8>,
    host_secret: Vec<u8>,
    ops: BTreeMap<String, Op>,
    run_deadline: Instant,
    state: Mutex<(HashSet<u64>, RunBudget, Stats)>,
    handler: Arc<dyn Handler>,
}

pub struct Broker {
    stop: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    accept: Option<std::thread::JoinHandle<()>>,
    shared: Arc<Shared>,
}

/// Read operations of a manifest, as the broker serves them.
pub fn read_ops(m: &Manifest) -> Vec<&blitz_manifest::Operation> {
    m.operations
        .iter()
        .filter(|o| o.kind == Kind::Read)
        .collect()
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
                let numeric = o
                    .numeric
                    .iter()
                    .filter_map(|(k, g)| {
                        let g = Grammar::parse(match g {
                            blitz_manifest::Grammar::Int53 => "int53",
                            blitz_manifest::Grammar::DecimalString => "decimal_string",
                            blitz_manifest::Grammar::IdString => "id_string",
                            blitz_manifest::Grammar::ProtocolNumber => "protocol_number",
                        })?;
                        Some((format!("/input/arguments{}", k.strip_prefix("/input")?), g))
                    })
                    .chain([("/input/call".to_owned(), Grammar::Int53)])
                    .collect();
                let op = Op {
                    numeric,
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
            state: Mutex::new((HashSet::new(), budget, Stats::default())),
            handler,
        });
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let (stop2, active2, shared2) = (stop.clone(), active.clone(), shared.clone());
        let accept = std::thread::spawn(move || {
            while !stop2.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        active2.fetch_add(1, Ordering::SeqCst);
                        let (shared3, active3) = (shared2.clone(), active2.clone());
                        std::thread::spawn(move || {
                            connection(stream, &shared3);
                            active3.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Ok(Self {
            stop,
            active,
            accept: Some(accept),
            shared,
        })
    }

    /// Stop admitting, wait boundedly for in-flight calls, and return the
    /// settled accounting.
    pub fn finish(mut self) -> Stats {
        self.shutdown();
        self.shared
            .state
            .lock()
            .map(|s| s.2.clone())
            .unwrap_or_default()
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.accept.take() {
            let _ = t.join();
        }
        let until = Instant::now() + IO_TIMEOUT;
        while self.active.load(Ordering::SeqCst) > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Request {
    call_hint: u64,
    tag: Option<[u8; 32]>,
    body: Vec<u8>,
}

fn read_request(stream: &mut UnixStream) -> Result<Request, &'static str> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEADER_BYTES {
            return Err("malformed_request");
        }
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return Err("malformed_request"),
        }
    }
    let text = std::str::from_utf8(&head).map_err(|_| "malformed_request")?;
    let lines: Vec<&str> = text.split("\r\n").filter(|l| !l.is_empty()).collect();
    if lines.len() > MAX_HEADER_LINES {
        return Err("malformed_request");
    }
    let (mut len, mut tag, mut call_hint) = (None, None, 0);
    for line in &lines[1.min(lines.len())..] {
        let Some((k, v)) = line.split_once(':') else {
            return Err("malformed_request");
        };
        let v = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "content-length" => {
                if len.is_some() {
                    return Err("malformed_request");
                }
                len = Some(v.parse::<usize>().map_err(|_| "malformed_request")?);
            }
            "x-blitz-mac" => {
                if tag.is_some() || v.len() != 64 {
                    return Err("bad_auth");
                }
                let mut t = [0u8; 32];
                for (i, chunk) in v.as_bytes().chunks(2).enumerate() {
                    t[i] =
                        u8::from_str_radix(std::str::from_utf8(chunk).map_err(|_| "bad_auth")?, 16)
                            .map_err(|_| "bad_auth")?;
                }
                tag = Some(t);
            }
            "x-blitz-call" => call_hint = v.parse().unwrap_or(0),
            "transfer-encoding" => return Err("malformed_request"),
            _ => {}
        }
    }
    let len = len.ok_or("malformed_request")?;
    if len > MAX_REQUEST {
        return Err("too_large");
    }
    let mut body = vec![0; len];
    stream
        .read_exact(&mut body)
        .map_err(|_| "malformed_request")?;
    Ok(Request {
        call_hint,
        tag,
        body,
    })
}

fn connection(mut stream: UnixStream, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let (call, reply) = match read_request(&mut stream) {
        Ok(req) => serve(req, shared),
        Err(code) => (0, refuse(shared, code)),
    };
    let body = reply.to_string();
    let tag: String = mac(&shared.host_secret, format!("{call}\n{body}").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nx-blitz-mac: {tag}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn refuse(shared: &Shared, code: &str) -> Value {
    if let Ok(mut s) = shared.state.lock() {
        s.2.refused += 1;
    }
    json!({"error": code})
}

fn serve(req: Request, shared: &Shared) -> (u64, Value) {
    let hint = req.call_hint;
    let Some(tag) = req.tag else {
        return (hint, refuse(shared, "bad_auth"));
    };
    if !constant_time_eq(&mac(&shared.sandbox_secret, &req.body), &tag) {
        return (hint, refuse(shared, "bad_auth"));
    }
    let raw = match parse(&req.body) {
        Ok(Raw::Obj(o)) => o,
        Ok(_) => return (hint, refuse(shared, "malformed_request")),
        Err(e) => return (hint, refuse(shared, e.code)),
    };
    let Some(Raw::Str(operation)) = raw.get("operation") else {
        return (hint, refuse(shared, "malformed_request"));
    };
    // Only read operations are registered; actions are never dispatchable.
    let Some(op) = shared.ops.get(operation) else {
        return (hint, refuse(shared, "unknown_operation"));
    };
    let canon = match apply_grammar(&Raw::Obj(raw.clone()), "/input", &op.numeric) {
        Ok(Canon::Obj(o)) => o,
        Ok(_) => return (hint, refuse(shared, "malformed_request")),
        Err(e) => return (hint, refuse(shared, e.code)),
    };
    let Some(Canon::Int(call)) = canon.get("call") else {
        return (hint, refuse(shared, "malformed_request"));
    };
    let call = match u64::try_from(*call) {
        Ok(c) if (1..=u64::from(u32::MAX)).contains(&c) => c,
        _ => return (hint, refuse(shared, "malformed_request")),
    };
    let arguments = canon.get("arguments").cloned().unwrap_or(Canon::Null);
    if let Err(path) = instance::validate(&op.input, &to_json(&arguments)) {
        let _ = path;
        return (call, refuse(shared, "invalid_argument"));
    }
    let (reservation, max_bytes) = {
        let Ok(mut st) = shared.state.lock() else {
            return (call, refuse(shared, "runtime_unavailable"));
        };
        if !st.0.insert(call) {
            drop(st);
            return (call, refuse(shared, "call_id_reuse"));
        }
        let (_, rows_left, bytes_left) = st.1.remaining();
        let rows = op.max_rows.min(rows_left);
        let bytes = op.max_bytes.min(bytes_left);
        match st.1.dispatch(rows, bytes) {
            Ok(r) => {
                st.2.calls += 1;
                (r, bytes)
            }
            Err(_) => {
                st.2.refused += 1;
                return (call, json!({"error": "budget_exhausted"}));
            }
        }
    };
    let deadline = (Instant::now() + op.timeout).min(shared.run_deadline);
    let ctx = CallContext {
        deadline,
        max_rows: op.max_rows,
        max_bytes,
    };
    let result = shared.handler.call(operation, &arguments, &ctx);
    let Ok(mut st) = shared.state.lock() else {
        return (call, json!({"error": "runtime_unavailable"}));
    };
    let reply = match result {
        Ok(out) => {
            let bytes = out.value.to_string().len() as u64;
            if st.1.consume(reservation, out.rows, bytes).is_err() {
                let _ = st.1.complete(reservation);
                json!({"error": "result_too_large"})
            } else if instance::validate(&op.output, &out.value).is_err() {
                let _ = st.1.complete(reservation);
                json!({"error": "backend_error"})
            } else {
                let _ = st.1.complete(reservation);
                st.2.rows += out.rows;
                st.2.bytes += bytes;
                json!({"value": out.value})
            }
        }
        Err(e) => {
            if e.settled {
                let _ = st.1.complete(reservation);
            } else {
                let _ = st.1.host_lost(reservation);
            }
            let code = if HANDLER_CODES.contains(&e.code.as_str()) {
                e.code.as_str()
            } else {
                "backend_error"
            };
            json!({"error": code})
        }
    };
    (call, reply)
}

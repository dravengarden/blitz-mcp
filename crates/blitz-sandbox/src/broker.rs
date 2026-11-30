//! Broker endpoint for one run: HTTP/1.1 over a private Unix socket.
//!
//! Every call is authenticated with the run's sandbox-direction HMAC secret,
//! parsed by the strict ingress (duplicate keys, lone surrogates, grammar),
//! checked for call-id reuse, debited against the run budget, then handed to
//! the integrator's [`Handler`].

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use blitz_core::budget::RunBudget;
use blitz_core::frame::{Channel, Secrets, mac};
use blitz_core::ingress::{Canon, Grammar, ingest};
use serde_json::{Value, json};

/// Integrator-provided read handler.
pub trait Handler: Send + Sync {
    fn call(&self, operation: &str, arguments: &Canon) -> Result<Value, String>;
}

/// One operation as seen by the broker.
#[derive(Clone)]
pub struct OpSpec {
    pub numeric: BTreeMap<String, Grammar>,
    pub max_rows: u64,
    pub max_bytes: u64,
}

pub struct Broker {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    path: std::path::PathBuf,
    pub stats: Arc<Mutex<Stats>>,
}

#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub calls: u64,
    pub bytes: u64,
    pub refused: u64,
}

const MAX_REQUEST: usize = 1 << 20;

impl Broker {
    pub fn start(
        path: &Path,
        secret: Vec<u8>,
        ops: BTreeMap<String, OpSpec>,
        budget: RunBudget,
        handler: Arc<dyn Handler>,
    ) -> std::io::Result<Self> {
        let listener = UnixListener::bind(path)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(Mutex::new(Stats::default()));
        let (stop2, stats2) = (stop.clone(), stats.clone());
        let state = Arc::new(Mutex::new((
            Channel::new(
                1,
                Secrets {
                    host: Vec::new(),
                    sandbox: secret.clone(),
                },
                64,
            ),
            budget,
        )));
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let reply = serve(
                    stream.try_clone(),
                    &secret,
                    &ops,
                    &state,
                    &*handler,
                    &stats2,
                );
                let _ = respond(stream, &reply);
            }
        });
        Ok(Self {
            stop,
            thread: Some(thread),
            path: path.to_owned(),
            stats,
        })
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.path);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn serve(
    stream: std::io::Result<UnixStream>,
    secret: &[u8],
    ops: &BTreeMap<String, OpSpec>,
    state: &Mutex<(Channel, RunBudget)>,
    handler: &dyn Handler,
    stats: &Mutex<Stats>,
) -> Value {
    let refuse = |code: &str| {
        stats.lock().map(|mut s| s.refused += 1).ok();
        json!({"error": code})
    };
    let Ok(stream) = stream else {
        return refuse("io");
    };
    let mut r = BufReader::new(stream);
    let (mut len, mut tag) = (0usize, String::new());
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 || line.len() > 8192 {
            return refuse("malformed_request");
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => len = v.trim().parse().unwrap_or(usize::MAX),
                "x-blitz-mac" => tag = v.trim().to_owned(),
                _ => {}
            }
        }
    }
    if len > MAX_REQUEST {
        return refuse("too_large");
    }
    let mut body = vec![0; len];
    if r.read_exact(&mut body).is_err() {
        return refuse("malformed_request");
    }
    let expected: String = mac(secret, &body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if expected != tag {
        return refuse("bad_auth");
    }
    // Peek the operation name to select its grammar, then parse strictly.
    let operation = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v["operation"].as_str().map(str::to_owned))
        .unwrap_or_default();
    let Some(op) = ops.get(&operation) else {
        return refuse("unknown_operation");
    };
    let mut numeric: BTreeMap<String, Grammar> = op
        .numeric
        .iter()
        .filter_map(|(k, g)| {
            k.strip_prefix("/input")
                .map(|rest| (format!("/input/arguments{rest}"), *g))
        })
        .collect();
    numeric.insert("/input/call".into(), Grammar::Int53);
    let parsed = match ingest(&body, &numeric) {
        Ok(Canon::Obj(o)) => o,
        Ok(_) => return refuse("malformed_request"),
        Err(e) => return refuse(e.code),
    };
    let (Some(Canon::Int(call)), Some(arguments)) = (parsed.get("call"), parsed.get("arguments"))
    else {
        return refuse("malformed_request");
    };
    let reservation = {
        let Ok(mut st) = state.lock() else {
            return refuse("internal");
        };
        if st.0.open_as(*call as u64).is_err() {
            return refuse("call_id_reuse");
        }
        match st.1.dispatch(op.max_rows, op.max_bytes) {
            Ok(r) => r,
            Err(_) => return refuse("budget_exhausted"),
        }
    };
    let result = handler.call(&operation, arguments);
    let mut st = state.lock().expect("broker state");
    st.0.cancel(*call as u64);
    match result {
        Ok(value) => {
            let bytes = value.to_string().len() as u64;
            if st.1.consume(reservation, 0, bytes).is_err() {
                let _ = st.1.complete(reservation);
                return refuse("result_too_large");
            }
            let _ = st.1.complete(reservation);
            if let Ok(mut s) = stats.lock() {
                s.calls += 1;
                s.bytes += bytes;
            }
            json!({"value": value})
        }
        Err(code) => {
            let _ = st.1.complete(reservation);
            json!({"error": code})
        }
    }
}

fn respond(mut stream: UnixStream, body: &Value) -> std::io::Result<()> {
    let text = body.to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
        text.len()
    )
}

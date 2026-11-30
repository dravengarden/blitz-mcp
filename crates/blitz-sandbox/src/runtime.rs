//! Program runtime.
//!
//! TS is stripped by esbuild and the program runs in `workerd test` mode; both
//! run inside bubblewrap and are launched by the independent supervisor under
//! one absolute deadline. Inside workerd, three workers run in separate
//! isolates:
//!
//! - `program` (untrusted): the program plus a best-effort native validator;
//!   its only binding is `GATEWAY`.
//! - `gateway` (trusted): broker binding and both direction secrets; re-parses
//!   requests as plain data, assigns call ids, signs requests and verifies
//!   signed replies.
//! - `runner` (trusted): calls the program once and prints the single
//!   nonce-tagged terminal envelope.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use blitz_core::budget::RunBudget;
use blitz_manifest::Manifest;
use serde_json::{Value, json};

use crate::b64;
use crate::broker::{Broker, Handler, read_ops};

const PROGRAM_SHIM: &str = include_str!("../js/program_shim.js");
const GATEWAY: &str = include_str!("../js/gateway.js");
const RUNNER: &str = include_str!("../js/runner.js");
const MAX_SOURCE: usize = 32 * 1024;
const MAX_COMPILED: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Every containment guarantee must pass its self-check.
    Production,
    /// Explicitly unsafe development mode: missing guarantees are reported,
    /// not fatal.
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

#[derive(Debug, Clone)]
pub struct RunLimits {
    /// One absolute budget covering compilation and execution.
    pub timeout: Duration,
    pub memory_bytes: u64,
    pub calls: u64,
    pub bytes: u64,
    pub max_output: usize,
}

impl Default for RunLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            memory_bytes: 512 << 20,
            calls: 16,
            bytes: 1 << 20,
            max_output: 16 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Value {
        value: Value,
        calls: u64,
        bytes: u64,
        elapsed: Duration,
    },
    Error {
        code: String,
        path: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct Checks {
    pub cgroup: bool,
    pub egress_denied: bool,
    /// Sandboxes see only the tools' store closures, not the whole store.
    pub closure_limited: bool,
    pub seccomp: bool,
}

pub struct Runtime {
    tools: Tools,
    sup: Child,
    sup_in: ChildStdin,
    sup_out: BufReader<ChildStdout>,
    root: PathBuf,
    workerd_mounts: Vec<PathBuf>,
    esbuild_mounts: Vec<PathBuf>,
    ca: Option<PathBuf>,
    pub checks: Checks,
}

/// Removes a run directory on every exit path.
struct RunDir(PathBuf);

impl Drop for RunDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn closure(path: &Path) -> Option<Vec<PathBuf>> {
    let out = Command::new("nix-store")
        .arg("-qR")
        .arg(path)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let paths: Vec<PathBuf> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(PathBuf::from)
        .collect();
    (!paths.is_empty()).then_some(paths)
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_ok();
    assert!(ok, "/dev/urandom unavailable");
    buf.iter().map(|b| format!("{b:02x}")).collect()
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

fn valid_code(c: &str) -> bool {
    let b = c.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || *x == b'_')
}

/// Only schema-shaped paths (`/input/...` with identifier segments) are
/// surfaced; anything containing program-controlled text is dropped.
fn valid_path(p: &str) -> bool {
    p.len() <= 128
        && p.starts_with("/input")
        && p.split('/').skip(2).all(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

impl Runtime {
    /// Start the supervisor in a fresh delegated user scope and run the
    /// self-checks. In production mode any failed guarantee refuses startup.
    pub fn start(tools: Tools, root: &Path, mode: Mode) -> Result<Self, String> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root)
            .map_err(|e| format!("run_root: {e}"))?;
        let meta = std::fs::symlink_metadata(root).map_err(|e| format!("run_root: {e}"))?;
        let uid = std::fs::metadata("/proc/self")
            .map(|m| m.uid())
            .unwrap_or(u32::MAX);
        if meta.file_type().is_symlink() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            return Err("run_root: must be a private directory owned by this user".into());
        }
        // <root>/<16 hex>/sock/b must fit a Unix socket path (108 bytes).
        if root.as_os_str().len() + 24 > 100 {
            return Err("run_root: path too long for Unix sockets".into());
        }
        let mut sup = Command::new("systemd-run")
            .args([
                "--user",
                "--scope",
                "--quiet",
                "-p",
                "Delegate=yes",
                "--slice=blitz.slice",
                "--",
            ])
            .arg(&tools.supervisor)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("supervisor_spawn: {e}"))?;
        let sup_in = sup.stdin.take().ok_or("supervisor_stdin")?;
        let mut sup_out = BufReader::new(sup.stdout.take().ok_or("supervisor_stdout")?);
        let mut ready = String::new();
        sup_out
            .read_line(&mut ready)
            .map_err(|e| format!("supervisor_ready: {e}"))?;
        let ready: Value =
            serde_json::from_str(&ready).unwrap_or(json!({"ready": false, "error": "no_reply"}));
        if ready["ready"] != true {
            let _ = sup.kill();
            let _ = sup.wait();
            return Err(format!("runtime_unavailable: {}", ready["error"]));
        }
        let workerd_closure = closure(&tools.workerd);
        let esbuild_closure = closure(&tools.esbuild);
        let closure_limited = workerd_closure.is_some() && esbuild_closure.is_some();
        let store = vec![PathBuf::from("/nix/store")];
        let mut rt = Self {
            workerd_mounts: workerd_closure.unwrap_or_else(|| store.clone()),
            esbuild_mounts: esbuild_closure.unwrap_or(store),
            ca: std::fs::canonicalize("/etc/ssl/certs/ca-certificates.crt").ok(),
            tools,
            sup,
            sup_in,
            sup_out,
            root: root.to_owned(),
            checks: Checks {
                cgroup: true,
                egress_denied: false,
                closure_limited,
                seccomp: false,
            },
        };
        rt.checks.egress_denied = rt.egress_probe();
        let missing: Vec<&str> = [
            ("egress", rt.checks.egress_denied),
            ("closure", rt.checks.closure_limited),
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

    /// Egress is denied only if neither a reachable host-local listener nor an
    /// Internet destination can be contacted, and the listener saw nothing.
    fn egress_probe(&mut self) -> bool {
        struct Nothing;
        impl Handler for Nothing {
            fn call(
                &self,
                _: &str,
                _: &blitz_core::ingress::Canon,
                _: &crate::broker::CallContext,
            ) -> Result<crate::broker::Output, crate::broker::HandlerError> {
                Err(crate::broker::HandlerError {
                    code: "not_found".into(),
                    settled: true,
                })
            }
        }
        let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
            return false;
        };
        let Ok(port) = listener.local_addr().map(|a| a.port()) else {
            return false;
        };
        let _ = listener.set_nonblocking(true);
        let program = format!(
            "const out = []; for (const u of ['http://127.0.0.1:{port}/', 'https://example.com/']) {{ try {{ await fetch(u); out.push('reached'); }} catch (e) {{ out.push('blocked'); }} }} return out;"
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
            &RunLimits::default(),
        );
        let contacted = listener.accept().is_ok();
        !contacted
            && matches!(outcome, Outcome::Value { ref value, .. } if value == &json!(["blocked", "blocked"]))
    }

    fn supervise(
        &mut self,
        argv: &[String],
        stdin: &[u8],
        memory: u64,
        timeout: Duration,
        max_output: usize,
    ) -> Value {
        let req = json!({
            "argv": argv,
            "stdin_b64": b64::encode(stdin),
            "limits": {
                "memory_bytes": memory,
                "pids": 64,
                "cpu_quota_us": 100_000,
                "cpu_period_us": 100_000,
                "timeout_ms": timeout.as_millis().max(1) as u64,
                "max_output": max_output,
            }
        });
        if writeln!(self.sup_in, "{req}")
            .and_then(|_| self.sup_in.flush())
            .is_err()
        {
            return json!({"verdict": "supervisor_lost"});
        }
        let mut line = String::new();
        match self.sup_out.read_line(&mut line) {
            Ok(n) if n > 0 => {
                serde_json::from_str(&line).unwrap_or(json!({"verdict": "supervisor_lost"}))
            }
            _ => json!({"verdict": "supervisor_lost"}),
        }
    }

    fn bwrap(&self, mounts: &[PathBuf], binds: &[(PathBuf, &str)], cmd: &[String]) -> Vec<String> {
        let mut a: Vec<String> = [
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--cap-drop",
            "ALL",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let unique: BTreeSet<&PathBuf> = mounts.iter().collect();
        for m in unique {
            a.extend([
                "--ro-bind".into(),
                m.display().to_string(),
                m.display().to_string(),
            ]);
        }
        for (src, dst) in binds {
            a.extend([
                "--ro-bind".into(),
                src.display().to_string(),
                (*dst).to_owned(),
            ]);
        }
        a.extend(["--chdir".into(), "/".into()]);
        let mut argv = vec![self.tools.bwrap.display().to_string()];
        argv.extend(a);
        argv.extend(cmd.iter().cloned());
        argv
    }

    /// Run one read program against the read operations of `manifest`.
    pub fn run(
        &mut self,
        program: &str,
        language: &str,
        manifest: &Manifest,
        handler: Arc<dyn Handler>,
        limits: &RunLimits,
    ) -> Outcome {
        let started = Instant::now();
        let deadline = started + limits.timeout;
        let remaining = || deadline.saturating_duration_since(Instant::now());
        if program.len() > MAX_SOURCE || !matches!(language, "js" | "ts") {
            return err("invalid_argument", None);
        }
        let dir = self.root.join(random_hex(8));
        if std::fs::DirBuilder::new().mode(0o700).create(&dir).is_err() {
            return err("runtime_unavailable", None);
        }
        let guard = RunDir(dir.clone());
        let (code, sock) = (dir.join("code"), dir.join("sock"));
        for d in [&code, &sock] {
            if std::fs::DirBuilder::new().mode(0o700).create(d).is_err() {
                return err("runtime_unavailable", None);
            }
        }
        let body = format!("export default async ({{ api }}) => {{\n{program}\n}};\n");
        let js = if language == "ts" {
            let argv = self.bwrap(
                &self.esbuild_mounts,
                &[],
                &[
                    self.tools.esbuild.display().to_string(),
                    "--loader=ts".into(),
                    "--format=esm".into(),
                    "--log-level=error".into(),
                ],
            );
            let v = self.supervise(
                &argv,
                body.as_bytes(),
                limits.memory_bytes,
                remaining(),
                MAX_COMPILED,
            );
            match v["verdict"].as_str() {
                Some("completed") => {
                    String::from_utf8_lossy(&b64::decode(v["output_b64"].as_str().unwrap_or("")))
                        .into_owned()
                }
                Some("deadline") => return err("deadline_exceeded", None),
                Some("failed" | "output_too_large") => return err("program_error", None),
                _ => return err("runtime_unavailable", None),
            }
        } else {
            body
        };
        let reads: Vec<Value> = read_ops(manifest)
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
        let (sandbox_secret, host_secret, nonce) = (random_hex(32), random_hex(32), random_hex(16));
        let files = [
            ("program_shim.js", PROGRAM_SHIM.to_owned()),
            ("gateway.js", GATEWAY.to_owned()),
            ("runner.js", RUNNER.to_owned()),
            ("program.js", js),
            ("operations.json", json!({"operations": reads}).to_string()),
            (
                "config.capnp",
                config(&sandbox_secret, &host_secret, &nonce),
            ),
        ];
        for (name, content) in files {
            if write_private(&code.join(name), &content).is_err() {
                return err("runtime_unavailable", None);
            }
        }
        let budget = RunBudget::new(limits.calls, u64::MAX, limits.bytes);
        let socket = sock.join("b");
        let broker = match Broker::start(
            &socket,
            sandbox_secret.into_bytes(),
            host_secret.into_bytes(),
            manifest,
            budget,
            deadline,
            handler,
        ) {
            Ok(b) => b,
            Err(_) => return err("runtime_unavailable", None),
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
            &self.workerd_mounts,
            &binds,
            &[
                self.tools.workerd.display().to_string(),
                "test".into(),
                "/run/blitz/config.capnp".into(),
            ],
        );
        let envelope_cap = limits.max_output + 4096;
        let v = self.supervise(
            &argv,
            b"",
            limits.memory_bytes,
            remaining(),
            envelope_cap + 64 * 1024,
        );
        let stats = broker.finish();
        drop(guard);
        match v["verdict"].as_str() {
            Some("completed") => {}
            Some("deadline") => return err("deadline_exceeded", None),
            Some("output_too_large") => return err("result_too_large", None),
            _ => return err("runtime_unavailable", None),
        }
        let out = String::from_utf8_lossy(&b64::decode(v["output_b64"].as_str().unwrap_or("")))
            .into_owned();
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
                Outcome::Value {
                    value: value.clone(),
                    calls: stats.calls,
                    bytes: stats.bytes,
                    elapsed: started.elapsed(),
                }
            }
            (Some(false), _) => {
                let code = parsed["code"]
                    .as_str()
                    .filter(|c| valid_code(c))
                    .unwrap_or("program_error");
                let path = parsed["path"]
                    .as_str()
                    .filter(|p| valid_path(p))
                    .map(str::to_owned);
                err(code, path)
            }
            _ => err("runtime_unavailable", None),
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.sup.kill();
        let _ = self.sup.wait();
    }
}

fn config(sandbox_secret: &str, host_secret: &str, nonce: &str) -> String {
    format!(
        r#"using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "runner", worker = (
      modules = [(name = "runner.js", esModule = embed "runner.js")],
      compatibilityDate = "2026-11-01",
      globalOutbound = "none",
      bindings = [(name = "PROGRAM", service = "program"), (name = "NONCE", text = "{nonce}")],
    )),
    (name = "program", worker = (
      modules = [
        (name = "program_shim.js", esModule = embed "program_shim.js"),
        (name = "program.js", esModule = embed "program.js"),
        (name = "operations.json", json = embed "operations.json"),
      ],
      compatibilityDate = "2026-11-01",
      globalOutbound = "none",
      bindings = [(name = "GATEWAY", service = "gateway")],
    )),
    (name = "gateway", worker = (
      modules = [(name = "gateway.js", esModule = embed "gateway.js")],
      compatibilityDate = "2026-11-01",
      globalOutbound = "none",
      bindings = [
        (name = "BROKER", service = "broker"),
        (name = "SANDBOX_SECRET", text = "{sandbox_secret}"),
        (name = "HOST_SECRET", text = "{host_secret}"),
      ],
    )),
    (name = "broker", external = (address = "unix:/sock/broker.sock", http = ())),
    (name = "none", network = (allow = [])),
  ],
);
"#
    )
}

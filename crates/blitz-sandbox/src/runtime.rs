//! Program runtime: TS stripping and execution in workerd inside bubblewrap,
//! both launched by the independent supervisor, with the broker as the only
//! reachable service.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use blitz_core::budget::RunBudget;
use serde_json::{Value, json};

use crate::b64;
use crate::broker::{Broker, Handler, OpSpec};

const SHIM: &str = include_str!("../js/shim.js");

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
    /// `BLITZ_SUPERVISOR`, falling back to `PATH`.
    pub fn from_env() -> Option<Self> {
        let find = |var: &str, name: &str| {
            std::env::var_os(var).map(PathBuf::from).or_else(|| {
                std::env::var_os("PATH").and_then(|p| {
                    std::env::split_paths(&p)
                        .map(|d| d.join(name))
                        .find(|f| f.is_file())
                })
            })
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
    pub seccomp: bool,
}

pub struct Runtime {
    tools: Tools,
    sup: Child,
    sup_in: ChildStdin,
    sup_out: BufReader<ChildStdout>,
    root: PathBuf,
    next: u64,
    pub checks: Checks,
}

impl Runtime {
    /// Start the supervisor in its own delegated user scope and run the
    /// self-checks. In production mode any failed guarantee refuses startup.
    pub fn start(tools: Tools, root: &Path, mode: Mode) -> Result<Self, String> {
        std::fs::create_dir_all(root).map_err(|e| format!("run_root: {e}"))?;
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
        let cgroup = ready["ready"] == true;
        if !cgroup {
            let _ = sup.kill();
            return Err(format!("runtime_unavailable: {}", ready["error"]));
        }
        let mut rt = Self {
            tools,
            sup,
            sup_in,
            sup_out,
            root: root.to_owned(),
            next: 0,
            checks: Checks {
                cgroup,
                egress_denied: false,
                seccomp: false,
            },
        };
        rt.checks.egress_denied = rt.egress_probe();
        let missing: Vec<&str> = [
            ("egress", rt.checks.egress_denied),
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

    fn egress_probe(&mut self) -> bool {
        struct Nothing;
        impl Handler for Nothing {
            fn call(&self, _: &str, _: &blitz_core::ingress::Canon) -> Result<Value, String> {
                Err("none".into())
            }
        }
        let program = "try { await fetch('https://example.com/'); return 'reached'; } catch (e) { return 'blocked'; }";
        matches!(
            self.run(program, "js", &json!({"operations": []}), Arc::new(Nothing), &RunLimits::default()),
            Outcome::Value { value: Value::String(ref s), .. } if s == "blocked"
        )
    }

    fn supervise(&mut self, argv: &[String], stdin: &[u8], limits: &RunLimits) -> Value {
        let req = json!({
            "argv": argv,
            "stdin_b64": b64::encode(stdin),
            "limits": {
                "memory_bytes": limits.memory_bytes,
                "pids": 64,
                "cpu_quota_us": 100_000,
                "cpu_period_us": 100_000,
                "timeout_ms": limits.timeout.as_millis() as u64,
                "max_output": limits.max_output + 4096,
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

    fn bwrap(&self, run: &Path, sock: Option<&Path>, cmd: &[String]) -> Vec<String> {
        let mut a: Vec<String> = [
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/nix/store",
            "/nix/store",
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
        // workerd refuses to start without a CA bundle; egress is denied, so a
        // read-only bundle grants nothing.
        if let Ok(ca) = std::fs::canonicalize("/etc/ssl/certs/ca-certificates.crt") {
            a.extend([
                "--ro-bind".into(),
                ca.display().to_string(),
                "/etc/ssl/certs/ca-certificates.crt".into(),
            ]);
        }
        a.extend([
            "--ro-bind".into(),
            run.display().to_string(),
            "/run/blitz".into(),
        ]);
        if let Some(s) = sock {
            a.extend(["--bind".into(), s.display().to_string(), "/sock".into()]);
        }
        a.extend(["--chdir".into(), "/run/blitz".into()]);
        let mut argv = vec![self.tools.bwrap.display().to_string()];
        argv.extend(a);
        argv.extend(cmd.iter().cloned());
        argv
    }

    /// Run one program. `operations` is `{"operations":[{name, numeric}]}`.
    pub fn run(
        &mut self,
        program: &str,
        language: &str,
        operations: &Value,
        handler: Arc<dyn Handler>,
        limits: &RunLimits,
    ) -> Outcome {
        let started = Instant::now();
        self.next += 1;
        let dir = self
            .root
            .join(format!("run-{}-{}", std::process::id(), self.next));
        let sock = dir.join("sock");
        let code = dir.join("code");
        let cleanup = |d: &Path| {
            let _ = std::fs::remove_dir_all(d);
        };
        if std::fs::create_dir_all(&sock)
            .and_then(|_| std::fs::create_dir_all(&code))
            .is_err()
        {
            return err("runtime_unavailable", None);
        }
        let body = format!("export default async ({{ api }}) => {{\n{program}\n}};\n");
        // Strip TypeScript inside the same containment as execution.
        let js = if language == "ts" {
            let argv = self.bwrap(
                &code,
                None,
                &[
                    self.tools.esbuild.display().to_string(),
                    "--loader=ts".into(),
                    "--format=esm".into(),
                    "--log-level=error".into(),
                ],
            );
            let v = self.supervise(&argv, body.as_bytes(), limits);
            if v["verdict"] != "completed" {
                cleanup(&dir);
                return err("program_error", Some("compile".into()));
            }
            String::from_utf8_lossy(&b64::decode(v["output_b64"].as_str().unwrap_or("")))
                .into_owned()
        } else {
            body
        };
        let secret = random_hex(32);
        let nonce = random_hex(16);
        let ops: BTreeMap<String, OpSpec> = operations["operations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| {
                let numeric = o["numeric"].as_object().map(|m| {
                    m.iter()
                        .filter_map(|(k, g)| {
                            Some((k.clone(), blitz_core::ingress::Grammar::parse(g.as_str()?)?))
                        })
                        .collect()
                })?;
                Some((
                    o["name"].as_str()?.to_owned(),
                    OpSpec {
                        numeric,
                        max_rows: 0,
                        max_bytes: limits.bytes,
                    },
                ))
            })
            .collect();
        let files = [
            ("shim.js", SHIM.to_owned()),
            ("program.js", js),
            ("operations.json", operations.to_string()),
            ("config.capnp", config(&secret, &nonce)),
        ];
        for (name, content) in files {
            if std::fs::write(code.join(name), content).is_err() {
                cleanup(&dir);
                return err("runtime_unavailable", None);
            }
        }
        let budget = RunBudget::new(limits.calls, u64::MAX, limits.bytes);
        let broker = match Broker::start(
            &sock.join("broker.sock"),
            secret.into_bytes(),
            ops,
            budget,
            handler,
        ) {
            Ok(b) => b,
            Err(_) => {
                cleanup(&dir);
                return err("runtime_unavailable", None);
            }
        };
        let argv = self.bwrap(
            &code,
            Some(&sock),
            &[
                self.tools.workerd.display().to_string(),
                "test".into(),
                "config.capnp".into(),
            ],
        );
        let v = self.supervise(&argv, b"", limits);
        let stats = broker.stats.lock().map(|s| s.clone()).unwrap_or_default();
        drop(broker);
        cleanup(&dir);
        let verdict = v["verdict"].as_str().unwrap_or("");
        match verdict {
            "completed" | "failed" => {}
            "deadline" => return err("deadline_exceeded", None),
            "output_too_large" => return err("result_too_large", None),
            _ => return err("runtime_unavailable", Some(verdict.to_owned())),
        }
        // workerd exits non-zero when the test handler throws; our shim never
        // throws, so parse the nonce-tagged line regardless of exit status.
        let out = String::from_utf8_lossy(&b64::decode(v["output_b64"].as_str().unwrap_or("")))
            .into_owned();
        let tagged = |kind: &str| {
            let prefix = format!("{kind} {nonce} ");
            out.lines()
                .rev()
                .find_map(|l| l.strip_prefix(&prefix).map(str::to_owned))
        };
        if let Some(r) = tagged("BLITZ_RESULT") {
            let parsed: Value = serde_json::from_str(&r).unwrap_or(Value::Null);
            if r.len() > limits.max_output {
                return err("result_too_large", None);
            }
            return Outcome::Value {
                value: parsed["value"].clone(),
                calls: stats.calls,
                bytes: stats.bytes,
                elapsed: started.elapsed(),
            };
        }
        if let Some(e) = tagged("BLITZ_ERROR") {
            let parsed: Value = serde_json::from_str(&e).unwrap_or(Value::Null);
            return err(
                parsed["code"].as_str().unwrap_or("program_error"),
                parsed["path"].as_str().map(str::to_owned),
            );
        }
        err("program_error", None)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.sup.kill();
        let _ = self.sup.wait();
    }
}

fn err(code: &str, path: Option<String>) -> Outcome {
    Outcome::Error {
        code: code.to_owned(),
        path,
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_ok();
    assert!(ok, "/dev/urandom unavailable");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn config(secret: &str, nonce: &str) -> String {
    format!(
        r#"using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "main", worker = .w),
    (name = "broker", external = (address = "unix:/sock/broker.sock", http = ())),
    (name = "none", network = (allow = [])),
  ],
);
const w :Workerd.Worker = (
  modules = [
    (name = "shim.js", esModule = embed "shim.js"),
    (name = "program.js", esModule = embed "program.js"),
    (name = "operations.json", json = embed "operations.json"),
  ],
  compatibilityDate = "2026-11-01",
  globalOutbound = "none",
  bindings = [
    (name = "BROKER", service = "broker"),
    (name = "SECRET", text = "{secret}"),
    (name = "NONCE", text = "{nonce}"),
  ],
);
"#
    )
}

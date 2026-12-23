use crate::{
    BwrapSandbox, CodeActFailure, Runner, RunnerError, RunnerFuture, RunnerRequest, SdkResult,
};
use blitz_protocol::Error;
use rustix::process::{Pid, Signal, kill_process_group};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io,
    path::PathBuf,
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::mpsc,
    task::JoinSet,
};

/// The child of the TypeScript package, so that both languages behave alike.
const CHILD: &str = include_str!("embedded/child.mjs");
const FRAME_OVERHEAD: usize = 64 * 1024;

/// Runs each program in a fresh Node.js process, version 24 or later.
///
/// The process has an empty environment, no file, process, worker or addon
/// permission and no code generation from strings. The program gets a separate
/// realm that contains only ECMAScript built-ins and the SDK.
///
/// Node.js does not claim to contain hostile code, and its permission model does
/// not cover the network here. Add a [`sandbox`](Self::sandbox), or use another
/// [`Runner`], for untrusted programs.
#[derive(Clone, Debug)]
pub struct NodeRunner {
    node: PathBuf,
    max_heap_mib: u32,
    sandbox: Option<BwrapSandbox>,
}

impl NodeRunner {
    /// Use the Node.js executable at an absolute path.
    ///
    /// # Errors
    /// Fails for a relative path; the search path of the host is not used.
    pub fn new(node: impl Into<PathBuf>) -> Result<Self, Error> {
        let node = node.into();
        if !node.is_absolute() {
            return Err(Error::new("invalid_path"));
        }
        Ok(Self {
            node,
            max_heap_mib: 128,
            sandbox: None,
        })
    }

    /// Limit the V8 heap, 128 MiB by default. This does not limit the total memory
    /// of the process.
    ///
    /// # Errors
    /// Fails below 16 MiB.
    pub fn max_heap_mib(mut self, limit: u32) -> Result<Self, Error> {
        if limit < 16 {
            return Err(Error::new("invalid_limits"));
        }
        self.max_heap_mib = limit;
        Ok(self)
    }

    /// Run every process in a sandbox.
    #[must_use]
    pub fn sandbox(mut self, sandbox: BwrapSandbox) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    fn args(&self) -> Vec<OsString> {
        [
            "--permission",
            "--disallow-code-generation-from-strings",
            "--no-warnings",
            &format!("--max-old-space-size={}", self.max_heap_mib),
            "--input-type=module",
            "--eval",
            CHILD,
        ]
        .map(Into::into)
        .into()
    }

    async fn execute(
        self,
        args: Vec<OsString>,
        request: RunnerRequest,
    ) -> Result<Value, RunnerError> {
        if request.stopped.is_cancelled() {
            return Err(RunnerError::Crashed);
        }
        let (command, cgroup) = if let Some(sandbox) = &self.sandbox {
            sandbox
                .command(&self.node, args)
                .map_err(|_| RunnerError::Crashed)?
        } else {
            let mut command = Command::new(&self.node);
            command.args(args);
            (command, None)
        };
        let result = match spawn(command) {
            Ok(process) => supervise(process, &request).await,
            Err(_) => Err(RunnerError::Crashed),
        };
        if let Some(cgroup) = cgroup {
            cgroup.remove().await;
        }
        result
    }
}

impl Runner for NodeRunner {
    fn run(&self, request: RunnerRequest) -> RunnerFuture {
        Box::pin(self.clone().execute(self.args(), request))
    }
}

fn spawn(mut command: Command) -> io::Result<Process> {
    command
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // Its own group, so that descendants are killed with it.
        .process_group(0)
        .spawn()
        .map(Process)
}

/// Kills the process group on drop, unless the leader was already waited for.
struct Process(Child);

impl Process {
    fn kill(&self) {
        let leader = self.0.id().and_then(|id| i32::try_from(id).ok());
        if let Some(leader) = leader.and_then(Pid::from_raw) {
            // Fails only if the group has already ended.
            let _ = kill_process_group(leader, Signal::KILL);
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.kill();
    }
}

async fn supervise(mut process: Process, request: &RunnerRequest) -> Result<Value, RunnerError> {
    let (Some(stdin), Some(stdout)) = (process.0.stdin.take(), process.0.stdout.take()) else {
        return Err(RunnerError::Crashed);
    };
    let (outbox, messages) = mpsc::unbounded_channel();
    let result = tokio::select! {
        biased;
        () = request.stopped.cancelled() => Err(RunnerError::Crashed),
        result = converse(request, stdout, &outbox) => result,
        // Separate from reading, since the child does not read while it writes.
        () = write(stdin, messages) => Err(RunnerError::Crashed),
    };
    process.kill();
    // Hold the result, and so the slot, until the process is gone.
    let _ = process.0.wait().await;
    result
}

async fn write(mut stdin: ChildStdin, mut messages: mpsc::UnboundedReceiver<Value>) {
    while let Some(message) = messages.recv().await {
        if stdin
            .write_all(format!("{message}\n").as_bytes())
            .await
            .is_err()
        {
            break;
        }
    }
    // The child closed its input; what it has written decides the result.
    std::future::pending::<()>().await;
}

/// Everything the child writes is untrusted.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Message {
    Call {
        id: u64,
        symbol: String,
        #[serde(default)]
        args: Value,
    },
    Done {
        #[serde(default)]
        value: Value,
    },
    FailedCall {
        id: u64,
    },
    Error {
        message: String,
    },
    SyntaxError {
        message: String,
    },
}

async fn converse(
    request: &RunnerRequest,
    stdout: ChildStdout,
    outbox: &mpsc::UnboundedSender<Value>,
) -> Result<Value, RunnerError> {
    // The receiver lives as long as this conversation.
    let send = |message: Value| {
        let _ = outbox.send(message);
    };
    send(json!({
        "type": "start",
        "source": request.source,
        "root": request.root,
        "bindings": request.bindings,
    }));
    let mut lines = Lines {
        stdout: BufReader::new(stdout),
        buffer: Vec::new(),
        limit: request.max_result_bytes.saturating_add(FRAME_OVERHEAD),
    };
    let mut seen = BTreeSet::new();
    let mut failures: BTreeMap<u64, Box<CodeActFailure>> = BTreeMap::new();
    let mut calls: JoinSet<(u64, SdkResult)> = JoinSet::new();
    loop {
        let line = tokio::select! {
            Some(finished) = calls.join_next() => {
                let Ok((id, result)) = finished else {
                    return Err(RunnerError::Crashed);
                };
                match result {
                    Ok(value) => {
                        send(json!({"type": "result", "id": id, "ok": true, "value": value}));
                    }
                    Err(error) => {
                        send(json!({"type": "result", "id": id, "ok": false, "error": error}));
                        failures.insert(id, error);
                    }
                }
                continue;
            }
            line = lines.next() => line?,
        };
        let message = match serde_json::from_str(&well_formed(&line)) {
            Ok(message) => message,
            Err(error) if error.to_string().starts_with("recursion limit exceeded") => {
                return Err(RunnerError::Runtime(
                    "The program passed or returned data that is nested too deeply".into(),
                ));
            }
            Err(_) => return Err(RunnerError::Crashed),
        };
        match message {
            Message::Call { id, symbol, args } => {
                if !seen.insert(id) {
                    return Err(RunnerError::Crashed);
                }
                let sdk = request.sdk.clone();
                calls.spawn(async move { (id, sdk.call(symbol, args).await) });
            }
            Message::Done { value } => return Ok(value),
            Message::FailedCall { id } => {
                return Err(failures
                    .remove(&id)
                    .map_or(RunnerError::Crashed, RunnerError::Sdk));
            }
            Message::Error { message } => return Err(RunnerError::Runtime(message)),
            Message::SyntaxError { message } => return Err(RunnerError::Syntax(message)),
        }
    }
}

struct Lines {
    stdout: BufReader<ChildStdout>,
    /// The incomplete line; it survives when [`Lines::next`] is dropped.
    buffer: Vec<u8>,
    limit: usize,
}

impl Lines {
    async fn next(&mut self) -> Result<String, RunnerError> {
        // One more than the limit, for the line break.
        let room = self.limit + 1 - self.buffer.len();
        let read = (&mut self.stdout)
            .take(room as u64)
            .read_until(b'\n', &mut self.buffer)
            .await;
        if self.buffer.last() == Some(&b'\n') {
            let line = String::from_utf8_lossy(&self.buffer).into_owned();
            self.buffer.clear();
            return Ok(line);
        }
        Err(match read {
            Ok(_) if self.buffer.len() > self.limit => RunnerError::ResultTooLarge,
            _ => RunnerError::Crashed,
        })
    }
}

/// Replace escaped lone surrogates, which JavaScript strings may hold after
/// slicing and Rust strings may not, by U+FFFD.
fn well_formed(json: &str) -> Cow<'_, str> {
    let unit = |at: usize| {
        let digits = json.get(at..at + 6)?.strip_prefix("\\u")?;
        u16::from_str_radix(digits, 16).ok()
    };
    let mut out = String::new();
    let mut copied = 0;
    let mut from = 0;
    while let Some(found) = json[from..].find('\\') {
        let at = from + found;
        from = match unit(at) {
            Some(0xd800..=0xdbff) if matches!(unit(at + 6), Some(0xdc00..=0xdfff)) => at + 12,
            Some(0xd800..=0xdfff) => {
                out.push_str(&json[copied..at]);
                out.push_str("\\ufffd");
                copied = at + 6;
                copied
            }
            // Another escape: skip the escaped character, which may be a backslash.
            _ => at + 1 + json[at + 1..].chars().next().map_or(0, char::len_utf8),
        };
    }
    if copied == 0 {
        return Cow::Borrowed(json);
    }
    out.push_str(&json[copied..]);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::{NodeRunner, well_formed};
    use crate::{BwrapSandbox, CgroupLimits, RunnerError, RunnerRequest, Sdk, SdkResult};
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, path::PathBuf, time::Duration};
    use tokio_util::sync::CancellationToken;

    fn on_path(name: &str) -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|directory| directory.join(name))
            .find(|file| file.is_file())
    }

    /// Run a script with full Node.js privileges, so that only a sandbox can stop it.
    async fn privileged(sandbox: BwrapSandbox, script: &str) -> Result<Value, RunnerError> {
        let runner = NodeRunner::new(on_path("node").unwrap()).unwrap();
        let request = RunnerRequest {
            source: String::new(),
            root: "sdk".into(),
            bindings: BTreeMap::new(),
            timeout: Duration::from_secs(20),
            max_calls: 1,
            max_result_bytes: 4096,
            stopped: CancellationToken::new(),
            sdk: Sdk::new(|_, _| async { SdkResult::Ok(Value::Null) }),
        };
        let script = format!(
            "const done = (value) => console.log(JSON.stringify({{ type: 'done', value }}));{script}"
        );
        let args = vec!["-e".into(), script.into()];
        let running = runner.sandbox(sandbox).execute(args, request);
        tokio::time::timeout(Duration::from_secs(30), running)
            .await
            .unwrap()
    }

    /// `None` where bubblewrap cannot run, unless the environment requires it.
    async fn sandbox() -> Option<BwrapSandbox> {
        let sandbox = on_path("bwrap").and_then(|bwrap| BwrapSandbox::new(bwrap).ok());
        if let Some(sandbox) = sandbox
            && privileged(sandbox.clone(), "done(1)").await == Ok(json!(1))
        {
            return Some(sandbox);
        }
        assert!(
            std::env::var_os("BLITZ_REQUIRE_BWRAP").is_none(),
            "bwrap must be usable"
        );
        None
    }

    #[tokio::test]
    async fn the_sandbox_contains_a_privileged_process() {
        let Some(sandbox) = sandbox().await else {
            return;
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let script = r#"
            const fs = require("node:fs");
            const denied = (f) => { try { f(); return false; } catch { return true; } };
            const socket = require("node:net").connect(PORT, "127.0.0.1");
            const report = (network) => done({
              network,
              environment: Object.keys(process.env).filter((name) => name !== "PWD"),
              passwd: denied(() => fs.readFileSync("/etc/passwd")),
              sources: denied(() => fs.readFileSync(SOURCE)),
              write: ["/x", "/tmp/x", "/usr/x"].every((path) => denied(() => fs.writeFileSync(path, ""))),
              processes: fs.readdirSync("/proc").filter((name) => /^\d+$/.test(name)).length,
              capabilities: /^CapEff:\s*0+$/m.test(fs.readFileSync("/proc/self/status", "utf8")),
              seccomp: /^Seccomp:\s*(\d)/m.exec(fs.readFileSync("/proc/self/status", "utf8"))[1],
            });
            socket.on("connect", () => report("connected")).on("error", (error) => report(error.code));"#
            .replace("PORT", &listener.local_addr().unwrap().port().to_string())
            .replace("SOURCE", &json!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).to_string());
        let seen = privileged(sandbox, &script).await.unwrap();
        assert!(seen["processes"].as_u64().unwrap() <= 2, "{seen}");
        let mut seen = seen;
        seen.as_object_mut().unwrap().remove("processes");
        assert_eq!(
            seen,
            json!({
                "network": "EPERM",
                "environment": [],
                "passwd": true,
                "sources": true,
                "write": true,
                "capabilities": true,
                "seccomp": "2",
            })
        );
    }

    /// Run this in a delegated cgroup with `tools/in_cgroup.sh`.
    #[tokio::test]
    async fn the_sandbox_limits_memory_and_processes() {
        let Some(parent) = std::env::var_os("BLITZ_TEST_CGROUP").map(PathBuf::from) else {
            return;
        };
        let limits = CgroupLimits {
            parent: parent.clone(),
            memory_bytes: 192 * 1024 * 1024,
            max_processes: 32,
        };
        let sandbox = sandbox().await.unwrap().limits(limits).unwrap();
        assert_eq!(privileged(sandbox.clone(), "done(1)").await, Ok(json!(1)));
        // Buffers are outside the V8 heap.
        let memory = "const kept = []; while (true) kept.push(Buffer.alloc(1 << 24, 1));";
        assert_eq!(
            privileged(sandbox.clone(), memory).await,
            Err(RunnerError::Crashed)
        );
        let processes = r#"
            let refused = 0;
            for (let i = 0; i < 40; i++)
              require("node:child_process")
                .spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], { stdio: "ignore" })
                .on("error", () => refused++);
            setTimeout(() => done(refused), 500);"#;
        let refused = privileged(sandbox, processes).await;
        assert!(refused != Ok(json!(0)), "{refused:?}");
        let left = std::fs::read_dir(parent).unwrap().flatten();
        let left = left.filter(|entry| entry.file_name().to_string_lossy().starts_with("blitz-"));
        assert_eq!(left.count(), 0);
    }

    #[test]
    fn a_sandbox_that_cannot_be_enforced_is_refused() {
        const MEMORY: u64 = 64 * 1024 * 1024;

        assert!(BwrapSandbox::new("bwrap").is_err());
        let Ok(sandbox) = BwrapSandbox::new("/usr/bin/bwrap") else {
            return;
        };
        let limits = |parent: &str, memory_bytes, max_processes| {
            sandbox.clone().limits(CgroupLimits {
                parent: parent.into(),
                memory_bytes,
                max_processes,
            })
        };
        let code =
            |parent, memory, processes| limits(parent, memory, processes).unwrap_err().to_string();
        assert_ne!(
            code("/nonexistent", MEMORY - 1, 16),
            code("/nonexistent", MEMORY, 16)
        );
        assert_ne!(
            code("/nonexistent", MEMORY, 15),
            code("/nonexistent", MEMORY, 16)
        );
        assert_ne!(
            code("nonexistent", MEMORY, 16),
            code("/nonexistent", MEMORY, 16)
        );
        assert!(sandbox.read_only_paths(["usr".into()]).is_err());
    }

    #[test]
    fn only_lone_surrogates_are_replaced() {
        for (json, expected) in [
            (r#""plain""#, r#""plain""#),
            (r#""\ud83d\ude00""#, r#""\ud83d\ude00""#),
            (r#""\ud83d""#, r#""\ufffd""#),
            (r#""a\ude00\ud83db\\ud83d""#, r#""a\ufffd\ufffdb\\ud83d""#),
            (r#""\ud83d\ud83d\ude00""#, r#""\ufffd\ud83d\ude00""#),
            (r#""\n\é\u00e9""#, r#""\n\é\u00e9""#),
            ("\\", "\\"),
        ] {
            assert_eq!(well_formed(json), expected);
        }
    }
}

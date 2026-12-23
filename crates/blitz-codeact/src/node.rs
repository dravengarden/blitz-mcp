use crate::{CodeActFailure, Runner, RunnerError, RunnerFuture, RunnerRequest, SdkResult};
use blitz_protocol::Error;
use rustix::process::{Pid, Signal, kill_process_group};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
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
const CHILD: &str = include_str!("child.mjs");
const FRAME_OVERHEAD: usize = 64 * 1024;

/// Runs each program in a fresh Node.js process, version 24 or later.
///
/// The process has an empty environment, no file, process, worker or addon
/// permission and no code generation from strings. The program gets a separate
/// realm that contains only ECMAScript built-ins and the SDK.
///
/// Node.js does not claim to contain hostile code, and its permission model does
/// not cover the network here. Use another [`Runner`] for untrusted programs.
#[derive(Clone, Debug)]
pub struct NodeRunner {
    node: PathBuf,
    max_heap_mib: u32,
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

    fn command(&self) -> Command {
        let mut command = Command::new(&self.node);
        command
            .args([
                "--permission",
                "--disallow-code-generation-from-strings",
                "--no-warnings",
                &format!("--max-old-space-size={}", self.max_heap_mib),
                "--input-type=module",
                "--eval",
                CHILD,
            ])
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Its own group, so that descendants are killed with it.
            .process_group(0);
        command
    }
}

impl Runner for NodeRunner {
    fn run(&self, request: RunnerRequest) -> RunnerFuture {
        let command = self.command();
        Box::pin(async move { execute(command, request).await })
    }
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

async fn execute(mut command: Command, request: RunnerRequest) -> Result<Value, RunnerError> {
    if request.stopped.is_cancelled() {
        return Err(RunnerError::Crashed);
    }
    let mut process = Process(command.spawn().map_err(|_| RunnerError::Crashed)?);
    let (Some(stdin), Some(stdout)) = (process.0.stdin.take(), process.0.stdout.take()) else {
        return Err(RunnerError::Crashed);
    };
    let (outbox, messages) = mpsc::unbounded_channel();
    let result = tokio::select! {
        biased;
        () = request.stopped.cancelled() => Err(RunnerError::Crashed),
        result = converse(&request, stdout, &outbox) => result,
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
    use super::well_formed;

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

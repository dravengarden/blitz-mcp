use std::{
    collections::HashMap,
    env, fmt,
    io::{self, BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

use crate::{
    keeper::{Request, Response},
    spec::{Exec, Outcome, Spec},
};

/// Why a sandbox gave no answer.
#[derive(Debug)]
pub enum Error {
    /// It could not be created, or it would not have been contained.
    NotOpened(String),
    /// The request was refused. Nothing ran.
    Refused(String),
    /// The sandbox is gone. Whether the command ran is unknown.
    Gone,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::NotOpened(reason) => write!(f, "the sandbox could not be opened: {reason}"),
            Self::Refused(reason) => write!(f, "refused: {reason}"),
            Self::Gone => f.write_str("the sandbox is gone"),
        }
    }
}

impl std::error::Error for Error {}

/// `None` once the keeper has ended.
type Waiting = Option<HashMap<u64, mpsc::Sender<Result<Option<Outcome>, String>>>>;

/// A running sandbox. Dropping it ends everything in it.
pub struct Sandbox {
    keeper: Child,
    input: Option<Mutex<ChildStdin>>,
    waiting: Arc<Mutex<Waiting>>,
    next: AtomicU64,
}

impl Sandbox {
    /// Start a sandbox and check that it is contained.
    ///
    /// `helper` is an executable that calls [`dispatch`](crate::dispatch) first:
    /// the `blitz-sandbox` binary, or the current executable.
    ///
    /// # Errors
    ///
    /// Fails when systemd, cgroup delegation or bubblewrap is not available,
    /// and when a check from inside finds the containment incomplete.
    pub fn open(helper: &Path, spec: &Spec) -> Result<Self, Error> {
        let failed = |e: io::Error| Error::NotOpened(e.to_string());
        let mut keeper = Command::new("systemd-run")
            .args(["--user", "--scope", "--quiet", "--collect"])
            .args(["--property=Delegate=yes", "--property=OOMPolicy=continue"])
            .arg(format!(
                "--property=RuntimeMaxSec={}",
                spec.limits.lifetime_secs
            ))
            .arg("--")
            .arg(helper)
            .arg("blitz-keep")
            .env("XDG_RUNTIME_DIR", runtime_directory())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        let (Some(input), Some(output)) = (keeper.stdin.take(), keeper.stdout.take()) else {
            return Err(Error::NotOpened("no pipe".to_string()));
        };
        let (ready, opened) = mpsc::channel();
        let waiting = Arc::new(Mutex::new(Some(HashMap::from([(0, ready)]))));
        std::thread::spawn({
            let waiting = waiting.clone();
            move || {
                for line in BufReader::new(output).lines().map_while(Result::ok) {
                    let Ok(Response { number, result }) = serde_json::from_str(&line) else {
                        break;
                    };
                    let mut waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(to) = waiting.as_mut().and_then(|w| w.remove(&number)) {
                        let _ = to.send(result);
                    }
                }
                // Dropping the senders wakes everyone who still waits.
                *waiting.lock().unwrap_or_else(PoisonError::into_inner) = None;
            }
        });
        let sandbox = Self {
            keeper,
            input: Some(Mutex::new(input)),
            waiting,
            next: AtomicU64::new(1),
        };
        // If this fails, the keeper has ended and the channel tells.
        let _ = sandbox.write(spec);
        match opened.recv() {
            Ok(Ok(_)) => Ok(sandbox),
            Ok(Err(reason)) => Err(Error::NotOpened(reason)),
            Err(_) => Err(Error::NotOpened("the keeper did not start".to_string())),
        }
    }

    /// Run a command and wait until it ends or yields. Commands may run at the
    /// same time, from several threads.
    ///
    /// # Errors
    ///
    /// Fails when the request is refused or the sandbox has ended. A command
    /// that fails is not an error.
    pub fn exec(&self, exec: Exec) -> Result<Outcome, Error> {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let (send, receive) = mpsc::channel();
        match &mut *self.waiting.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(waiting) => waiting.insert(number, send),
            None => return Err(Error::Gone),
        };
        self.write(&Request { number, exec })
            .map_err(|_| Error::Gone)?;
        match receive.recv() {
            Ok(Ok(Some(outcome))) => Ok(outcome),
            Ok(Err(reason)) => Err(Error::Refused(reason)),
            Ok(Ok(None)) | Err(_) => Err(Error::Gone),
        }
    }

    fn write(&self, message: &impl serde::Serialize) -> io::Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        let input = self.input.as_ref().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut input = input.lock().unwrap_or_else(PoisonError::into_inner);
        input.write_all(&line)?;
        input.flush()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        drop(self.input.take());
        let _ = self.keeper.wait();
    }
}

fn runtime_directory() -> std::ffi::OsString {
    env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| {
        let user = rustix::process::getuid();
        format!("/run/user/{}", user.as_raw()).into()
    })
}

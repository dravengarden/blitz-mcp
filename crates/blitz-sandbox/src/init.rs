//! The first process inside: starts commands and collects what ends.
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::{Command, Stdio},
    sync::{Arc, Condvar, Mutex, PoisonError},
};

use rustix::{
    fs::statvfs,
    io::Errno,
    process::{WaitOptions, wait},
};

use crate::{
    entry::{COMMANDS, INSIDE, LOGS},
    spec::Output,
    wire::{Facts, FromInit, ToInit, receive, send},
};

/// What `job wait` prints at most.
pub const JOB_OUTPUT: usize = 20_000;

/// The first process of each command, by process id.
#[derive(Default)]
struct Started {
    ids: Mutex<HashMap<i32, String>>,
    more: Condvar,
}

pub fn run(args: &[String]) -> io::Result<()> {
    let limit: usize = args.first().and_then(|n| n.parse().ok()).unwrap_or(0);
    let shell = args.get(1..).unwrap_or_default().to_vec();
    let keeper = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let answers = Arc::new(Mutex::new(keeper.try_clone()?));
    let answer = move |message: &FromInit| {
        let keeper = answers.lock().unwrap_or_else(PoisonError::into_inner);
        send(&keeper, message, &[])
    };
    answer(&FromInit::Ready(facts()?))?;

    let started = Arc::new(Started::default());
    std::thread::spawn({
        let (started, answer) = (started.clone(), answer.clone());
        move || collect(&started, limit, &answer)
    });
    loop {
        // The keeper is gone: ending the first process ends all of them.
        let Ok((message, fds)) = receive(&keeper) else {
            return Ok(());
        };
        match message {
            ToInit::Start { id } => {
                let mut ids = started.ids.lock().unwrap_or_else(PoisonError::into_inner);
                match start(&id, &shell, fds) {
                    Ok(pid) => {
                        ids.insert(pid, id);
                        started.more.notify_all();
                    }
                    Err(e) => answer(&FromInit::NotStarted {
                        id,
                        reason: e.to_string(),
                    })?,
                }
            }
            ToInit::Peek { id } => {
                let output = output(&id, limit).unwrap_or_default();
                answer(&FromInit::Peeked { id, output })?;
            }
        }
    }
}

fn start(id: &str, shell: &[String], fds: Vec<OwnedFd>) -> io::Result<i32> {
    let [group, text]: [OwnedFd; 2] = fds
        .try_into()
        .map_err(|_| io::Error::other("descriptors are missing"))?;
    let directory = format!("{LOGS}/{id}");
    fs::create_dir(&directory)?;
    let command = format!("{COMMANDS}/{id}");
    io::copy(&mut File::from(text), &mut File::create(&command)?)?;
    let log = File::create(format!("{directory}/log"))?;
    let child = Command::new(INSIDE)
        .args(["blitz-enter", "inside"])
        .args(shell)
        .arg(command)
        .stdin(Stdio::from(group))
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    i32::try_from(child.id()).map_err(io::Error::other)
}

/// Collect every process that ends, also those whose parent is gone.
fn collect(started: &Started, limit: usize, answer: &impl Fn(&FromInit) -> io::Result<()>) {
    loop {
        match wait(WaitOptions::empty()) {
            Ok(Some((pid, status))) => {
                let mut ids = started.ids.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(id) = ids.remove(&pid.as_raw_nonzero().get()) else {
                    continue;
                };
                drop(ids);
                let exit = status
                    .exit_status()
                    .or_else(|| status.terminating_signal().map(|s| 128 + s))
                    .unwrap_or(-1);
                // Best effort: with full logs `job` cannot tell, but the keeper can.
                let _ =
                    File::create(format!("{LOGS}/{id}/exit")).and_then(|mut f| write!(f, "{exit}"));
                let _ = fs::remove_file(format!("{COMMANDS}/{id}"));
                let output = output(&id, limit).unwrap_or_default();
                if answer(&FromInit::Ended { id, exit, output }).is_err() {
                    return;
                }
            }
            Err(Errno::CHILD) => {
                let ids = started.ids.lock().unwrap_or_else(PoisonError::into_inner);
                if ids.is_empty() {
                    drop(started.more.wait(ids));
                }
            }
            _ => {}
        }
    }
}

/// The log, without its middle if it is longer than `limit`.
pub fn output(id: &str, limit: usize) -> io::Result<Output> {
    let log = File::open(format!("{LOGS}/{id}/log"))?;
    let bytes = log.metadata()?.len();
    let full = statvfs(LOGS)?.f_bavail == 0;
    let read = |from: u64, count: usize| -> io::Result<String> {
        let mut part = Vec::new();
        (&log).seek(SeekFrom::Start(from))?;
        (&log).take(count as u64).read_to_end(&mut part)?;
        Ok(String::from_utf8_lossy(&part).into_owned())
    };
    if bytes <= limit as u64 {
        return Ok(Output {
            head: read(0, limit)?,
            tail: None,
            bytes,
            full,
        });
    }
    let half = limit / 2;
    Ok(Output {
        head: read(0, half)?,
        tail: Some(read(bytes - half as u64, half)?),
        bytes,
        full,
    })
}

fn facts() -> io::Result<Facts> {
    let status = fs::read_to_string("/proc/self/status")?;
    let field = |name: &str| {
        let line = status.lines().find_map(|l| l.strip_prefix(name));
        line.map(str::trim).unwrap_or_default().to_string()
    };
    let devices = fs::read_to_string("/proc/net/dev")?;
    let names = devices.lines().skip(2).filter_map(|l| l.split(':').next());
    Ok(Facts {
        seccomp: field("Seccomp:"),
        no_new_privileges: field("NoNewPrivs:"),
        capabilities: ["CapEff:", "CapPrm:", "CapBnd:", "CapAmb:"]
            .map(field)
            .to_vec(),
        interfaces: names.map(|n| n.trim().to_string()).collect(),
        process: std::process::id(),
    })
}

//! The roles that one executable plays besides its own.
use std::{
    env, fs,
    io::{self, Write},
    os::unix::process::CommandExt,
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

use rustix::{
    process::{Pid, Signal, kill_process},
    thread::{CpuSet, sched_getaffinity, sched_setaffinity},
};

use crate::{init, keeper};

/// Where the executable is found inside.
pub const INSIDE: &str = "/run/blitz/sandbox";
/// A directory for `PATH`, with the `job` command.
pub const INSIDE_BIN: &str = "/run/blitz/bin";
/// Command texts while they run. Apart from the logs, so that full logs do not
/// prevent the command that cleans them up.
pub const COMMANDS: &str = "/run/blitz/commands";
/// Logs and exit codes.
pub const LOGS: &str = "/out";

/// Do the work of a helper process, if this process was started as one.
///
/// Call it first in `main` of an executable that is given to
/// [`Sandbox::open`](crate::Sandbox::open).
#[must_use]
pub fn dispatch() -> Option<ExitCode> {
    let mut args = env::args();
    let called = args.next()?;
    let args: Vec<String> = args.collect();
    let result = if called == "job" || called.ends_with("/job") {
        job(&args)
    } else {
        match args.first().map(String::as_str) {
            Some("blitz-keep") => keeper::run(),
            Some("blitz-init") => init::run(&args[1..]),
            Some("blitz-enter") => enter(&args[1..]),
            _ => return None,
        }
    };
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    })
}

/// Join a cgroup, then become another program.
///
/// `outside CGROUP CPUS PROGRAM...` or `inside PROGRAM...`, where the cgroup's
/// `cgroup.procs` is the standard input.
fn enter(args: &[String]) -> io::Result<()> {
    let bad = || io::Error::other("bad arguments");
    let program = match args.first().map(String::as_str) {
        Some("outside") => {
            fs::write(args.get(1).ok_or_else(bad)?, "0")?;
            limit_cpus(args.get(2).and_then(|n| n.parse().ok()).ok_or_else(bad)?)?;
            &args[3..]
        }
        Some("inside") => {
            rustix::io::write(io::stdin(), b"0")?;
            // A command dies before the first process does.
            fs::write("/proc/self/oom_score_adj", "500")?;
            &args[1..]
        }
        _ => return Err(bad()),
    };
    let (name, rest) = program.split_first().ok_or_else(bad)?;
    let mut command = Command::new(name);
    command.args(rest);
    if args[0] == "inside" {
        command.stdin(Stdio::null());
    }
    Err(command.exec())
}

/// Leave only `count` of the CPUs this process may use, so that programs start
/// as many threads as they are allowed to run.
fn limit_cpus(count: usize) -> io::Result<()> {
    let allowed = sched_getaffinity(None)?;
    let mut chosen = CpuSet::new();
    let usable = (0..CpuSet::MAX_CPU).filter(|cpu| allowed.is_set(*cpu));
    let usable: Vec<usize> = usable.collect();
    // Different sandboxes should not all sit on the first CPUs.
    let start = std::process::id() as usize;
    for i in 0..count.min(usable.len()) {
        chosen.set(usable[(start + i) % usable.len()]);
    }
    Ok(sched_setaffinity(None, &chosen)?)
}

const USAGE: &str = "usage: job status | job wait <id> | job cancel <id>";

/// Look after commands that outlived their call. Runs inside.
fn job(args: &[String]) -> io::Result<()> {
    let mut out = io::stdout();
    let id = args.get(1).filter(|id| keeper::is_id(id));
    match (args.first().map(String::as_str), id) {
        (Some("status"), None) => {
            for entry in fs::read_dir(LOGS)?.flatten() {
                let id = entry.file_name();
                let state = match fs::read_to_string(entry.path().join("exit")) {
                    Ok(code) => format!("ended with {}", code.trim()),
                    Err(_) => "running".to_string(),
                };
                writeln!(out, "{}\t{state}", id.display())?;
            }
            Ok(())
        }
        (Some("wait"), Some(id)) => {
            let directory = format!("{LOGS}/{id}");
            if !fs::exists(&directory)? {
                return Err(io::Error::other("no such job"));
            }
            loop {
                if let Ok(code) = fs::read_to_string(format!("{directory}/exit")) {
                    let output = init::output(id, init::JOB_OUTPUT)?;
                    write!(out, "{}", output.head)?;
                    if let Some(tail) = output.tail {
                        write!(out, "\n[...] all of it is in {directory}/log\n{tail}")?;
                    }
                    writeln!(out, "\n[job {id} ended with {}]", code.trim())?;
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        (Some("cancel"), Some(id)) => {
            let suffix = format!("/{}", keeper::cgroup_name(id));
            let mut killed = 0;
            for entry in fs::read_dir("/proc")?.flatten() {
                let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
                    continue;
                };
                let group = fs::read_to_string(entry.path().join("cgroup")).unwrap_or_default();
                if group.trim_end().ends_with(&suffix)
                    && let Some(pid) = Pid::from_raw(pid)
                    && kill_process(pid, Signal::KILL).is_ok()
                {
                    killed += 1;
                }
            }
            writeln!(out, "killed {killed} processes")
        }
        _ => Err(io::Error::other(USAGE)),
    }
}

//! Independent run supervisor over a delegated cgroup v2 subtree.
//!
//! The supervisor is the only component that launches program processes. It
//! creates the run's cgroup, records an absolute monotonic deadline, launches
//! the command into the group, and records exactly one terminal verdict after
//! closing the group and verifying it is recursively empty. Output is released
//! only for `Completed`, and `Completed` is recorded only if the deadline has
//! not passed at recording time.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Limits {
    pub memory_bytes: u64,
    pub pids: u64,
    /// `cpu.max` quota and period in microseconds.
    pub cpu_quota_us: u64,
    pub cpu_period_us: u64,
    pub timeout: Duration,
    pub max_output: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Completed { output: Vec<u8> },
    Failed { exit: Option<i32> },
    Deadline,
    OutputTooLarge,
    ContainmentFailure(&'static str),
}

/// A delegated cgroup subtree owned by this supervisor instance.
pub struct Delegated {
    root: PathBuf,
    next: u64,
}

impl Delegated {
    /// Take over the cgroup this process runs in: move ourselves into a leaf
    /// `sup`, enable controllers for children, and refuse if anything else is
    /// in the subtree root (fail closed).
    pub fn init() -> Result<Self, &'static str> {
        let own = std::fs::read_to_string("/proc/self/cgroup").map_err(|_| "no_proc_cgroup")?;
        let rel = own
            .lines()
            .find_map(|l| l.strip_prefix("0::"))
            .ok_or("not_cgroup_v2")?;
        let root = Path::new("/sys/fs/cgroup").join(rel.trim_start_matches('/'));
        let sup = root.join("sup");
        if !sup.exists() {
            std::fs::create_dir(&sup).map_err(|_| "cgroup_not_delegated")?;
        }
        std::fs::write(sup.join("cgroup.procs"), "0").map_err(|_| "cgroup_not_delegated")?;
        let others =
            std::fs::read_to_string(root.join("cgroup.procs")).map_err(|_| "cgroup_unreadable")?;
        if !others.trim().is_empty() {
            return Err("cgroup_root_not_empty");
        }
        for c in ["+memory", "+pids", "+cpu"] {
            std::fs::write(root.join("cgroup.subtree_control"), c)
                .map_err(|_| "controller_unavailable")?;
        }
        Ok(Self { root, next: 1 })
    }

    /// Launch `argv` into a fresh run cgroup and supervise it to one verdict.
    pub fn run(&mut self, argv: &[String], stdin: &[u8], limits: &Limits) -> Verdict {
        let id = self.next;
        self.next += 1;
        let group = self.root.join(format!("run-{}-{id}", std::process::id()));
        if std::fs::create_dir(&group).is_err() {
            return Verdict::ContainmentFailure("cgroup_create");
        }
        let writes = [
            ("memory.max", limits.memory_bytes.to_string()),
            ("memory.swap.max", "0".to_owned()),
            ("pids.max", limits.pids.to_string()),
            (
                "cpu.max",
                format!("{} {}", limits.cpu_quota_us, limits.cpu_period_us),
            ),
        ];
        for (file, value) in writes {
            if std::fs::write(group.join(file), value).is_err() {
                let _ = std::fs::remove_dir(&group);
                return Verdict::ContainmentFailure("cgroup_limits");
            }
        }
        // Deadline is fixed before anything is launched.
        let deadline = Instant::now() + limits.timeout;
        let verdict = launch_and_wait(&group, argv, stdin, limits, deadline);
        let closed = close(&group);
        let _ = std::fs::remove_dir(&group);
        match (verdict, closed) {
            (_, Err(e)) => Verdict::ContainmentFailure(e),
            (v, Ok(())) => v,
        }
    }
}

fn launch_and_wait(
    group: &Path,
    argv: &[String],
    stdin: &[u8],
    limits: &Limits,
    deadline: Instant,
) -> Verdict {
    // The launcher shell moves itself into the run group, then execs the
    // command; no process of the run exists outside the group.
    let procs = group.join("cgroup.procs");
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg("echo 0 > \"$1\" && shift && exec \"$@\"")
        .arg("blitz-launch")
        .arg(&procs)
        .args(argv)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return Verdict::ContainmentFailure("spawn");
    };
    if let Some(mut input) = child.stdin.take() {
        use std::io::Write;
        let _ = input.write_all(stdin);
    }
    let mut stdout = child.stdout.take().expect("piped stdout");
    let cap = limits.max_output;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(cap as u64 + 1).read_to_end(&mut buf);
        buf
    });
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // Close the group before deciding: descendants cannot outlive the run.
                let _ = std::fs::write(group.join("cgroup.kill"), "1");
                let output = reader.join().unwrap_or_default();
                // Recording happens now; a late completion never wins.
                if Instant::now() >= deadline {
                    return Verdict::Deadline;
                }
                if output.len() > cap {
                    return Verdict::OutputTooLarge;
                }
                return if status.success() {
                    Verdict::Completed { output }
                } else {
                    Verdict::Failed {
                        exit: status.code(),
                    }
                };
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = std::fs::write(group.join("cgroup.kill"), "1");
                let _ = child.wait();
                let _ = reader.join();
                return Verdict::Deadline;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(2)),
            Err(_) => return Verdict::ContainmentFailure("wait"),
        }
    }
}

/// Kill the group and verify it is recursively empty.
fn close(group: &Path) -> Result<(), &'static str> {
    let _ = std::fs::write(group.join("cgroup.kill"), "1");
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let events = std::fs::read_to_string(group.join("cgroup.events")).unwrap_or_default();
        if events.lines().any(|l| l == "populated 0") {
            return Ok(());
        }
        if Instant::now() >= until {
            return Err("group_not_empty");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

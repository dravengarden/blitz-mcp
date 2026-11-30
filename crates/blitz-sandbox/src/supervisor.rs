//! Independent run supervisor over a delegated cgroup v2 subtree.
//!
//! The supervisor is the only component that launches program processes:
//!
//! 1. It creates the run's cgroup and installs limits. The run's deadline is
//!    one absolute CLOCK_MONOTONIC instant chosen by the caller, so it holds
//!    across stages and process boundaries; nothing launches after it.
//! 2. A launcher moves itself into the run cgroup and then waits on a launch
//!    barrier; the supervisor releases it only after observing the launcher's
//!    pid inside the run cgroup, re-checking the deadline at the moment of
//!    release, so no run process ever executes outside the group or late. A
//!    launcher that loses its supervisor sees EOF at the barrier and exits.
//! 3. Input is fed, merged stdout/stderr drained and the child polled
//!    concurrently against the deadline.
//! 4. At exit or deadline it kills the group, verifies it recursively empty
//!    within a bounded cleanup window, and only then records exactly one
//!    verdict. `Completed` requires the deadline not to have passed at that
//!    moment. Output is released only with `Completed`.
//!
//! A group that cannot be emptied, or a launcher whose exit cannot be
//! confirmed, makes the supervisor unhealthy: it refuses further runs (fail
//! closed) and retains what it could not clean up until it is reaped.

use std::io::{Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const CLEANUP: Duration = Duration::from_secs(2);
const LAUNCHER: &str =
    "echo 0 > \"$1\" || exit 97; read -r go; [ \"$go\" = go ] || exit 98; shift; exec \"$@\"";

/// CLOCK_MONOTONIC in nanoseconds; shared by all processes on the host, so
/// one absolute deadline can cross process boundaries.
pub fn monotonic_ns() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    (t.tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(t.tv_nsec as u64)
}

/// Convert an absolute monotonic deadline into an `Instant`.
pub fn instant_at(deadline_ns: u64) -> Instant {
    Instant::now() + Duration::from_nanos(deadline_ns.saturating_sub(monotonic_ns()))
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub memory_bytes: u64,
    pub pids: u64,
    /// `cpu.max` quota and period in microseconds.
    pub cpu_quota_us: u64,
    pub cpu_period_us: u64,
    /// Absolute CLOCK_MONOTONIC deadline in nanoseconds.
    pub deadline_ns: u64,
    pub max_output: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Exit 0 before the deadline; stdout and stderr merged.
    Completed {
        output: Vec<u8>,
    },
    /// Non-zero exit; merged output kept for classification only.
    Failed {
        exit: Option<i32>,
        signal: Option<i32>,
        output: Vec<u8>,
    },
    Deadline,
    OutputTooLarge,
    ContainmentFailure(&'static str),
}

/// A delegated cgroup subtree owned exclusively by this supervisor instance.
pub struct Delegated {
    root: PathBuf,
    instance: String,
    next: u64,
    healthy: bool,
    /// Launchers whose exit could not be confirmed; kept so they are never
    /// silently dropped. Any entry makes the supervisor unhealthy.
    orphans: Vec<Child>,
}

fn random_hex(n: usize) -> String {
    let mut buf = vec![0u8; n];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_err()
    {
        let t = u128::from(monotonic_ns()) << 32 | u128::from(std::process::id());
        return format!("{t:032x}")[..n * 2].to_owned();
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn populated(group: &Path) -> Option<bool> {
    let events = std::fs::read_to_string(group.join("cgroup.events")).ok()?;
    events
        .lines()
        .find_map(|l| l.strip_prefix("populated "))
        .map(|v| v.trim() == "1")
}

/// Any process anywhere below `dir` other than in `except`?
fn foreign_processes(dir: &Path, except: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    if dir != except
        && std::fs::read_to_string(dir.join("cgroup.procs"))
            .map(|p| !p.trim().is_empty())
            .unwrap_or(true)
    {
        return true;
    }
    entries
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .any(|e| foreign_processes(&e.path(), except))
}

fn wait_populated(group: &Path, want: bool, until: Instant) -> bool {
    loop {
        if populated(group) == Some(want) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn in_group(procs: &Path, pid: &str) -> bool {
    std::fs::read_to_string(procs)
        .map(|p| p.lines().any(|l| l.trim() == pid))
        .unwrap_or(false)
}

/// Reap a killed child within the cleanup window; true only on confirmed exit.
fn reap(child: &mut Child) -> bool {
    let until = Instant::now() + CLEANUP;
    while Instant::now() < until {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => std::thread::sleep(Duration::from_millis(2)),
            Err(_) => return false,
        }
    }
    false
}

impl Delegated {
    /// Take over the cgroup this process runs in, which must be a fresh,
    /// exclusively delegated subtree: move into a new leaf `sup`, refuse if
    /// any other process lives anywhere in the subtree, enable controllers,
    /// and obtain positive evidence that `cgroup.kill` empties a populated
    /// group before reporting ready.
    pub fn init() -> Result<Self, &'static str> {
        let own = std::fs::read_to_string("/proc/self/cgroup").map_err(|_| "no_proc_cgroup")?;
        let rel = own
            .lines()
            .find_map(|l| l.strip_prefix("0::"))
            .ok_or("not_cgroup_v2")?;
        let root = Path::new("/sys/fs/cgroup").join(rel.trim_start_matches('/'));
        let sup = root.join("sup");
        std::fs::create_dir(&sup).map_err(|_| "cgroup_not_fresh_or_not_delegated")?;
        std::fs::write(sup.join("cgroup.procs"), "0").map_err(|_| "cgroup_not_delegated")?;
        if foreign_processes(&root, &sup) {
            return Err("cgroup_not_exclusive");
        }
        for c in ["+memory", "+pids", "+cpu"] {
            std::fs::write(root.join("cgroup.subtree_control"), c)
                .map_err(|_| "controller_unavailable")?;
        }
        let d = Self {
            root,
            instance: random_hex(8),
            next: 0,
            healthy: true,
            orphans: Vec::new(),
        };
        d.kill_probe()?;
        Ok(d)
    }

    /// Place a process blocked on a pipe this supervisor owns in a probe
    /// group, observe the group populated, kill it solely through
    /// `cgroup.kill`, and require exit by SIGKILL and the group's emptiness.
    /// If the supervisor dies mid-probe the process sees EOF and exits.
    fn kill_probe(&self) -> Result<(), &'static str> {
        let group = self.root.join(format!("probe-{}", self.instance));
        std::fs::create_dir(&group).map_err(|_| "kill_probe_failed")?;
        let result = (|| {
            let procs = group.join("cgroup.procs");
            let mut child = Command::new("/bin/sh")
                .arg("-c")
                .arg("echo 0 > \"$1\" || exit 97; read -r x; exit 0")
                .arg("blitz-probe")
                .arg(&procs)
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| "kill_probe_failed")?;
            let _hold = child.stdin.take();
            let pid = child.id().to_string();
            let until = Instant::now() + CLEANUP;
            while !in_group(&procs, &pid) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            let evidence = in_group(&procs, &pid)
                && populated(&group) == Some(true)
                && std::fs::write(group.join("cgroup.kill"), "1").is_ok()
                && reap(&mut child)
                && matches!(child.try_wait(), Ok(Some(s)) if s.signal() == Some(9))
                && wait_populated(&group, false, Instant::now() + CLEANUP);
            if !evidence {
                let _ = child.kill();
                let _ = child.wait();
                return Err("kill_probe_failed");
            }
            Ok(())
        })();
        let _ = std::fs::remove_dir(&group);
        result
    }

    pub fn healthy(&self) -> bool {
        self.healthy && self.orphans.is_empty()
    }

    /// Keep trying to reap retained launchers until `until`; true when none
    /// remain.
    pub fn reap_orphans(&mut self, until: Instant) -> bool {
        while !self.orphans.is_empty() && Instant::now() < until {
            self.orphans.retain_mut(|c| {
                let _ = c.kill();
                !matches!(c.try_wait(), Ok(Some(_)))
            });
            std::thread::sleep(Duration::from_millis(20));
        }
        self.orphans.is_empty()
    }

    /// Launch `argv` into a fresh run cgroup and supervise it to one verdict.
    pub fn run(&mut self, argv: &[String], stdin: &[u8], limits: &Limits) -> Verdict {
        if !self.healthy() {
            return Verdict::ContainmentFailure("supervisor_unhealthy");
        }
        let deadline = instant_at(limits.deadline_ns);
        if Instant::now() >= deadline {
            return Verdict::Deadline;
        }
        self.next += 1;
        let group = self
            .root
            .join(format!("run-{}-{}", self.instance, self.next));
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
        let candidate = launch_and_wait(&group, argv, stdin, limits, deadline, &mut self.orphans);
        // Close: kill and verify recursively empty within a bounded window.
        let kill_ok = std::fs::write(group.join("cgroup.kill"), "1").is_ok();
        if !kill_ok || !wait_populated(&group, false, Instant::now() + CLEANUP) {
            self.healthy = false;
            return Verdict::ContainmentFailure("group_not_empty");
        }
        let _ = std::fs::remove_dir(&group);
        // The single terminal decision happens only now.
        match candidate {
            Verdict::Completed { .. } if Instant::now() >= deadline => Verdict::Deadline,
            v => v,
        }
    }
}

fn launch_and_wait(
    group: &Path,
    argv: &[String],
    stdin: &[u8],
    limits: &Limits,
    deadline: Instant,
    orphans: &mut Vec<Child>,
) -> Verdict {
    let procs = group.join("cgroup.procs");
    let Ok((mut stdout, out_w)) = std::io::pipe() else {
        return Verdict::ContainmentFailure("pipe");
    };
    let Ok(err_w) = out_w.try_clone() else {
        return Verdict::ContainmentFailure("pipe");
    };
    let spawned = Command::new("/bin/sh")
        .arg("-c")
        .arg(LAUNCHER)
        .arg("blitz-launch")
        .arg(&procs)
        .args(argv)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(out_w)
        .stderr(err_w)
        .spawn();
    // The temporary Command (and its write ends) is gone; EOF is observable.
    let Ok(mut child) = spawned else {
        return Verdict::ContainmentFailure("spawn");
    };
    let pid = child.id().to_string();

    // Launch barrier: release only once the launcher is inside the run group.
    let placed = loop {
        if in_group(&procs, &pid) {
            break true;
        }
        if Instant::now() >= deadline || matches!(child.try_wait(), Ok(Some(_))) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    if !placed || Instant::now() >= deadline {
        let _ = child.kill();
        if !reap(&mut child) {
            orphans.push(child);
            return Verdict::ContainmentFailure("launcher_not_reaped");
        }
        return if Instant::now() >= deadline {
            Verdict::Deadline
        } else {
            Verdict::ContainmentFailure("placement")
        };
    }

    let mut input = child.stdin.take().expect("piped stdin");
    let mut payload = b"go\n".to_vec();
    payload.extend_from_slice(stdin);
    let (wtx, wrx) = mpsc::channel();
    std::thread::spawn(move || {
        // Re-check the absolute deadline at the moment of release: a late
        // writer never releases the barrier (the launcher then sees EOF).
        let ok = Instant::now() < deadline && input.write_all(&payload).is_ok();
        drop(input);
        let _ = wtx.send(ok);
    });
    let cap = limits.max_output;
    let (rtx, rrx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(cap as u64 + 1).read_to_end(&mut buf);
        let _ = rtx.send(buf);
    });

    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() >= deadline => break None,
            Ok(None) => std::thread::sleep(Duration::from_millis(2)),
            Err(_) => break None,
        }
    };
    let Some(status) = status else {
        let killed = std::fs::write(group.join("cgroup.kill"), "1").is_ok();
        let _ = child.kill();
        if !reap(&mut child) || !killed {
            orphans.push(child);
            return Verdict::ContainmentFailure("launcher_not_reaped");
        }
        return Verdict::Deadline;
    };
    // Close before reading the rest of the output so no descendant keeps it.
    let _ = std::fs::write(group.join("cgroup.kill"), "1");
    let wrote = wrx.recv_timeout(CLEANUP).unwrap_or(false);
    let Ok(output) = rrx.recv_timeout(CLEANUP) else {
        return Verdict::ContainmentFailure("output_not_closed");
    };
    if output.len() > cap {
        return Verdict::OutputTooLarge;
    }
    if !wrote {
        return if Instant::now() >= deadline {
            Verdict::Deadline
        } else {
            Verdict::Failed {
                exit: status.code(),
                signal: status.signal(),
                output,
            }
        };
    }
    if status.success() {
        Verdict::Completed { output }
    } else {
        Verdict::Failed {
            exit: status.code(),
            signal: status.signal(),
            output,
        }
    }
}

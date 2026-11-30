//! Independent run supervisor over a delegated cgroup v2 subtree.
//!
//! The supervisor is the only component that launches program processes:
//!
//! 1. It creates the run's cgroup and installs limits. The run's deadline is
//!    one absolute CLOCK_MONOTONIC instant chosen once by the caller, so it
//!    holds across stages and process boundaries.
//! 2. The trusted launcher (this binary in `--launch` mode) moves itself into
//!    the run cgroup and waits on a barrier byte-stream. The supervisor
//!    releases it only after observing it inside the group and before the
//!    deadline; the launcher checks the deadline again immediately before
//!    `exec`, so a launcher suspended across the deadline never runs the
//!    command. A launcher that loses its supervisor sees EOF and exits.
//! 3. Input is fed, stdout drained (stderr only when diagnostics are
//!    requested) and the child polled concurrently against the deadline.
//! 4. At exit or deadline it kills the group, verifies it recursively empty
//!    within a bounded cleanup window, and only then records exactly one
//!    verdict. `Completed` requires the deadline not to have passed at that
//!    moment. Output is released only with `Completed`.
//!
//! A group that cannot be emptied, or a launcher whose exit cannot be
//! confirmed, makes the supervisor unhealthy: it refuses further runs and
//! keeps retrying cleanup of what it retained until it succeeds.

use std::io::{Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const CLEANUP: Duration = Duration::from_secs(2);
const MAX_DIAGNOSTIC: u64 = 4096;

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
    /// Capture a bounded stderr diagnostic for failed runs (compiler stage).
    pub diagnostics: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Exit 0 before the deadline; stdout only.
    Completed {
        output: Vec<u8>,
    },
    /// Non-zero exit; a bounded stderr diagnostic only when requested.
    Failed {
        exit: Option<i32>,
        signal: Option<i32>,
        diagnostic: Vec<u8>,
    },
    Deadline,
    OutputTooLarge,
    ContainmentFailure(&'static str),
}

/// A delegated cgroup subtree owned exclusively by this supervisor instance.
pub struct Delegated {
    root: PathBuf,
    launcher: PathBuf,
    instance: String,
    next: u64,
    healthy: bool,
    /// Launchers whose exit could not be confirmed.
    orphans: Vec<Child>,
    /// Run groups that could not be emptied or removed.
    failed_groups: Vec<PathBuf>,
}

fn random_hex(n: usize) -> Result<String, &'static str> {
    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|_| "entropy_unavailable")?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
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

/// `--launch` mode: move into the run group, wait for the barrier token on
/// stdin (read byte by byte so the payload that follows stays unread),
/// re-check the absolute deadline, then exec the command.
pub fn launch_main(args: &[String]) -> ! {
    let (Some(procs), Some(deadline), Some(sep)) = (
        args.first(),
        args.get(1).and_then(|d| d.parse::<u64>().ok()),
        args.get(2),
    ) else {
        std::process::exit(96)
    };
    if sep != "--" || args.len() < 4 {
        std::process::exit(96);
    }
    if std::fs::write(procs, "0").is_err() {
        std::process::exit(97);
    }
    let mut token = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match rustix::io::read(rustix::stdio::stdin(), &mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) if token.len() < 8 => token.push(byte[0]),
            _ => std::process::exit(98),
        }
    }
    if token != b"go" || monotonic_ns() >= deadline {
        std::process::exit(98);
    }
    use std::os::unix::process::CommandExt;
    let err = Command::new(&args[3]).args(&args[4..]).exec();
    let _ = err;
    std::process::exit(99)
}

impl Delegated {
    /// Take over the cgroup this process runs in, which must be a fresh,
    /// exclusively delegated subtree, and obtain positive evidence that
    /// `cgroup.kill` empties a populated group before reporting ready.
    pub fn init() -> Result<Self, &'static str> {
        let launcher = std::env::current_exe()
            .and_then(std::fs::canonicalize)
            .map_err(|_| "launcher_unavailable")?;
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
            launcher,
            instance: random_hex(8)?,
            next: 0,
            healthy: true,
            orphans: Vec::new(),
            failed_groups: Vec::new(),
        };
        d.kill_probe()?;
        Ok(d)
    }

    /// Place a process blocked on a pipe this supervisor owns in a probe
    /// group, observe the group populated, kill it solely through
    /// `cgroup.kill`, and require exit by SIGKILL and the group's emptiness.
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
        self.healthy && self.orphans.is_empty() && self.failed_groups.is_empty()
    }

    /// Retry cleanup of everything retained until `until`; true when nothing
    /// remains. Health is not restored: a supervisor that lost control once
    /// keeps refusing runs.
    pub fn cleanup(&mut self, until: Instant) -> bool {
        loop {
            self.orphans.retain_mut(|c| {
                let _ = c.kill();
                !matches!(c.try_wait(), Ok(Some(_)))
            });
            self.failed_groups.retain(|g| {
                let _ = std::fs::write(g.join("cgroup.kill"), "1");
                !(populated(g) == Some(false) && std::fs::remove_dir(g).is_ok())
            });
            if self.orphans.is_empty() && self.failed_groups.is_empty() {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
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
        let candidate = launch_and_wait(
            &self.launcher,
            &group,
            argv,
            stdin,
            limits,
            deadline,
            &mut self.orphans,
        );
        let kill_ok = std::fs::write(group.join("cgroup.kill"), "1").is_ok();
        if !kill_ok
            || !wait_populated(&group, false, Instant::now() + CLEANUP)
            || std::fs::remove_dir(&group).is_err()
        {
            self.healthy = false;
            self.failed_groups.push(group);
            return Verdict::ContainmentFailure("group_not_empty");
        }
        if !self.orphans.is_empty() {
            self.healthy = false;
        }
        match candidate {
            Verdict::Completed { .. } if Instant::now() >= deadline => Verdict::Deadline,
            v => v,
        }
    }
}

fn read_bounded<R: Read + Send + 'static>(r: R, cap: u64) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = r.take(cap + 1).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

fn launch_and_wait(
    launcher: &Path,
    group: &Path,
    argv: &[String],
    stdin: &[u8],
    limits: &Limits,
    deadline: Instant,
    orphans: &mut Vec<Child>,
) -> Verdict {
    let procs = group.join("cgroup.procs");
    let spawned = Command::new(launcher)
        .arg("--launch")
        .arg(&procs)
        .arg(limits.deadline_ns.to_string())
        .arg("--")
        .args(argv)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if limits.diagnostics {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn();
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
        // The launcher re-checks the deadline before exec; this check only
        // avoids releasing a barrier that is already late.
        let ok = Instant::now() < deadline && input.write_all(&payload).is_ok();
        drop(input);
        let _ = wtx.send(ok);
    });
    let out = read_bounded(
        child.stdout.take().expect("piped stdout"),
        limits.max_output as u64,
    );
    let diag = child.stderr.take().map(|e| read_bounded(e, MAX_DIAGNOSTIC));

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
    // Close before draining so no descendant keeps the pipes open.
    let _ = std::fs::write(group.join("cgroup.kill"), "1");
    let wrote = wrx.recv_timeout(CLEANUP).unwrap_or(false);
    let Ok(output) = out.recv_timeout(CLEANUP) else {
        return Verdict::ContainmentFailure("output_not_closed");
    };
    let diagnostic = match diag {
        Some(rx) => match rx.recv_timeout(CLEANUP) {
            Ok(mut d) => {
                d.truncate(MAX_DIAGNOSTIC as usize);
                d
            }
            Err(_) => return Verdict::ContainmentFailure("output_not_closed"),
        },
        None => Vec::new(),
    };
    if output.len() > limits.max_output {
        return Verdict::OutputTooLarge;
    }
    if !wrote && Instant::now() >= deadline {
        return Verdict::Deadline;
    }
    if status.success() && wrote {
        Verdict::Completed { output }
    } else {
        Verdict::Failed {
            exit: status.code(),
            signal: status.signal(),
            diagnostic,
        }
    }
}

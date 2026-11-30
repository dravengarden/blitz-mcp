//! Independent run supervisor over a delegated cgroup v2 subtree.
//!
//! The supervisor is the only component that launches program processes:
//!
//! 1. It creates the run's cgroup and installs limits, then fixes an absolute
//!    monotonic deadline before anything is launched.
//! 2. A launcher moves itself into the run cgroup and then waits on a launch
//!    barrier; the supervisor releases it only after observing the launcher's
//!    pid inside the run cgroup, so no run process ever executes outside it.
//!    A launcher that loses its supervisor sees EOF at the barrier and exits.
//! 3. Input is fed, output drained and the child polled concurrently against
//!    the deadline.
//! 4. At exit or deadline it kills the group, verifies it recursively empty
//!    within a bounded cleanup window, and only then records exactly one
//!    verdict. `Completed` requires the deadline not to have passed at that
//!    moment. Output is released only with `Completed`.
//!
//! A group that cannot be emptied makes the supervisor unhealthy: it refuses
//! further runs (fail closed) and leaves the group for its owner to inspect.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const CLEANUP: Duration = Duration::from_secs(2);
const LAUNCHER: &str =
    "echo 0 > \"$1\" || exit 97; read -r go; [ \"$go\" = go ] || exit 98; shift; exec \"$@\"";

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

/// A delegated cgroup subtree owned exclusively by this supervisor instance.
pub struct Delegated {
    root: PathBuf,
    instance: String,
    next: u64,
    healthy: bool,
}

fn random_hex(n: usize) -> String {
    let mut buf = vec![0u8; n];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_err()
    {
        // Fall back to time and pid; uniqueness within one host is enough here.
        let t = Instant::now().elapsed().as_nanos() ^ u128::from(std::process::id());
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

impl Delegated {
    /// Take over the cgroup this process runs in, which must be a fresh,
    /// exclusively delegated subtree: move into a new leaf `sup`, refuse if
    /// any other process lives anywhere in the subtree, enable controllers,
    /// and probe limit installation, `cgroup.kill` and emptiness checks with a
    /// real process before reporting ready.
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
        let mut d = Self {
            root,
            instance: random_hex(8),
            next: 0,
            healthy: true,
        };
        let probe = Limits {
            memory_bytes: 64 << 20,
            pids: 8,
            cpu_quota_us: 100_000,
            cpu_period_us: 100_000,
            timeout: Duration::from_millis(300),
            max_output: 1024,
        };
        // A process that would run forever must be killed and the group emptied.
        match d.run(
            &["/bin/sh".into(), "-c".into(), "while :; do :; done".into()],
            b"",
            &probe,
        ) {
            Verdict::Deadline => Ok(d),
            _ => Err("kill_probe_failed"),
        }
    }

    pub fn healthy(&self) -> bool {
        self.healthy
    }

    /// Launch `argv` into a fresh run cgroup and supervise it to one verdict.
    pub fn run(&mut self, argv: &[String], stdin: &[u8], limits: &Limits) -> Verdict {
        if !self.healthy {
            return Verdict::ContainmentFailure("supervisor_unhealthy");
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
        let deadline = Instant::now() + limits.timeout;
        let candidate = launch_and_wait(&group, argv, stdin, limits, deadline);
        // Close: kill and verify recursively empty within a bounded window.
        let kill_ok = std::fs::write(group.join("cgroup.kill"), "1").is_ok();
        let until = Instant::now() + CLEANUP;
        let emptied = loop {
            match populated(&group) {
                Some(false) => break true,
                _ if Instant::now() >= until => break false,
                _ => std::thread::sleep(Duration::from_millis(2)),
            }
        };
        if !kill_ok || !emptied {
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
) -> Verdict {
    let procs = group.join("cgroup.procs");
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(LAUNCHER)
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
    let pid = child.id().to_string();

    // Launch barrier: release only once the launcher is inside the run group.
    let placed = loop {
        let inside = std::fs::read_to_string(&procs)
            .map(|p| p.lines().any(|l| l.trim() == pid))
            .unwrap_or(false);
        if inside {
            break true;
        }
        if Instant::now() >= deadline || matches!(child.try_wait(), Ok(Some(_))) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    if !placed {
        let _ = child.kill();
        reap(&mut child);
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
        let ok = input.write_all(&payload).is_ok();
        drop(input);
        let _ = wtx.send(ok);
    });
    let mut stdout = child.stdout.take().expect("piped stdout");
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
        let _ = std::fs::write(group.join("cgroup.kill"), "1");
        let _ = child.kill();
        reap(&mut child);
        return Verdict::Deadline;
    };
    // Close before reading the rest of stdout so no descendant keeps it open.
    let _ = std::fs::write(group.join("cgroup.kill"), "1");
    let wrote = wrx.recv_timeout(CLEANUP).unwrap_or(false);
    let Ok(output) = rrx.recv_timeout(CLEANUP) else {
        return Verdict::ContainmentFailure("output_not_closed");
    };
    if output.len() > cap {
        return Verdict::OutputTooLarge;
    }
    if !wrote {
        return Verdict::Failed {
            exit: status.code(),
        };
    }
    if status.success() {
        Verdict::Completed { output }
    } else {
        Verdict::Failed {
            exit: status.code(),
        }
    }
}

/// Reap a killed child within the cleanup window.
fn reap(child: &mut Child) {
    let until = Instant::now() + CLEANUP;
    while Instant::now() < until {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

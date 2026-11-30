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
//!    deadline; the launcher prepares the command first and checks the
//!    deadline again immediately before `exec` (exiting with a dedicated
//!    status on expiry), so a launcher suspended across the deadline never
//!    runs the command. A launcher that loses its supervisor sees EOF and
//!    exits. The launcher executable's identity is pinned at start-up.
//! 3. Input is fed, stdout drained (stderr only when diagnostics are
//!    requested) and the child polled concurrently against the deadline.
//! 4. At exit or deadline it kills the group, verifies it recursively empty
//!    within a bounded cleanup window, and only then records exactly one
//!    verdict. `Completed` requires the deadline not to have passed at that
//!    moment. Output is released only with `Completed`.
//!
//! A group that cannot be emptied, or a launcher whose exit cannot be
//! confirmed, makes the supervisor unhealthy: it refuses further runs and
//! keeps retrying cleanup of what it retained until it succeeds. Every run
//! group is addressed through a directory descriptor opened at creation, so
//! repeated kills reach only the original group, and a directory is removed
//! only while its path still names that same group.

use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustix::fs::{Mode, OFlags};

const CLEANUP: Duration = Duration::from_secs(2);
const MAX_DIAGNOSTIC: u64 = 4096;
/// Furthest permitted deadline from now, for every entry point.
pub const MAX_HORIZON: Duration = Duration::from_secs(600);
/// Launcher exit status: the deadline passed before `exec`.
pub const LAUNCH_EXPIRED: i32 = 95;
/// The launcher could not prepare the seccomp filter descriptor.
pub const LAUNCH_SECCOMP: i32 = 94;
/// How long after the run deadline the in-group watchdog kills the group.
pub const WATCHDOG_GRACE: Duration = Duration::from_secs(2);
/// Upper bound on a run's captured output.
pub const MAX_OUTPUT: usize = 16 << 20;

/// Fixed bubblewrap options every stage starts with. Only the supervisor
/// builds bubblewrap command lines; callers describe a [`Stage`].
const CONTAINMENT: [&str; 16] = [
    "--unshare-all",
    // --unshare-all only tries the user and cgroup namespaces; both are
    // mandatory here, so bubblewrap fails instead of skipping them.
    "--unshare-user",
    "--unshare-cgroup",
    "--die-with-parent",
    "--new-session",
    "--clearenv",
    "--cap-drop",
    "ALL",
    "--seccomp",
    crate::seccomp::FD_PLACEHOLDER,
    "--proc",
    "/proc",
    "--dev",
    "/dev",
    "--tmpfs",
    "/tmp",
];

/// What a contained stage mounts (read-only only) and runs.
#[derive(Debug, Clone)]
pub struct Stage {
    /// Paths mounted read-only at the same location.
    pub ro: Vec<PathBuf>,
    /// Read-only binds `(source, destination)`.
    pub binds: Vec<(PathBuf, PathBuf)>,
    /// Absolute executable and its arguments.
    pub command: Vec<String>,
}

/// Absolute, normalized (no `.`/`..`), valid UTF-8 path.
fn plain_absolute(p: &Path) -> Option<String> {
    use std::path::Component;
    let ok = p.is_absolute()
        && p.components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    ok.then(|| p.to_str().map(str::to_owned)).flatten()
}

impl Stage {
    /// The bubblewrap command line: pinned binary, fixed containment
    /// options, read-only mounts, then the command.
    fn argv(&self, bwrap: &Path) -> Option<Vec<String>> {
        let mut a = vec![bwrap.to_str()?.to_owned()];
        a.extend(CONTAINMENT.iter().map(|s| (*s).to_owned()));
        let unique: std::collections::BTreeSet<&PathBuf> = self.ro.iter().collect();
        for m in unique {
            let m = plain_absolute(m)?;
            a.extend(["--ro-bind".into(), m.clone(), m]);
        }
        for (src, dst) in &self.binds {
            a.extend([
                "--ro-bind".into(),
                plain_absolute(src)?,
                plain_absolute(dst)?,
            ]);
        }
        a.extend(["--chdir".into(), "/".into()]);
        let exe = self.command.first()?;
        plain_absolute(Path::new(exe))?;
        // The command follows the options; bubblewrap never parses it.
        a.extend(self.command.iter().cloned());
        Some(a)
    }
}

/// Whether `path` is a native ELF executable (a script would run through an
/// interpreter that cannot reopen a close-on-exec descriptor path).
fn is_elf(file: &std::fs::File) -> bool {
    let mut magic = [0u8; 4];
    rustix::io::pread(file, &mut magic, 0).is_ok_and(|n| n == 4) && magic == *b"\x7fELF"
}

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
    /// The request itself is unacceptable (e.g. beyond the horizon).
    Invalid(&'static str),
}

/// A cgroup created by this supervisor, held by a directory descriptor.
struct Group {
    path: PathBuf,
    dir: std::fs::File,
    dev: u64,
    ino: u64,
}

impl Group {
    fn create(path: PathBuf) -> Option<Self> {
        std::fs::create_dir(&path).ok()?;
        let opened = rustix::fs::open(
            &path,
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()
        .map(std::fs::File::from)
        .and_then(|dir| {
            let m = dir.metadata().ok()?;
            Some((dir, m.dev(), m.ino()))
        });
        match opened {
            Some((dir, dev, ino)) => Some(Self {
                path,
                dir,
                dev,
                ino,
            }),
            None => {
                let _ = std::fs::remove_dir(&path);
                None
            }
        }
    }

    fn open(&self, name: &str, flags: OFlags) -> rustix::io::Result<std::fs::File> {
        rustix::fs::openat(&self.dir, name, flags | OFlags::CLOEXEC, Mode::empty())
            .map(std::fs::File::from)
    }

    fn write(&self, name: &str, value: &str) -> bool {
        self.open(name, OFlags::WRONLY)
            .ok()
            .is_some_and(|mut f| f.write_all(value.as_bytes()).is_ok())
    }

    fn read(&self, name: &str) -> Option<String> {
        let mut s = String::new();
        self.open(name, OFlags::RDONLY)
            .ok()?
            .read_to_string(&mut s)
            .ok()?;
        Some(s)
    }

    fn kill(&self) -> bool {
        self.write("cgroup.kill", "1")
    }

    fn populated(&self) -> Option<bool> {
        self.read("cgroup.events")?
            .lines()
            .find_map(|l| l.strip_prefix("populated "))
            .map(|v| v.trim() == "1")
    }

    fn contains(&self, pid: &str) -> bool {
        self.read("cgroup.procs")
            .is_some_and(|p| p.lines().any(|l| l.trim() == pid))
    }

    /// The path still names the group this descriptor was opened on.
    fn at_path(&self) -> bool {
        std::fs::symlink_metadata(&self.path)
            .is_ok_and(|m| m.dev() == self.dev && m.ino() == self.ino)
    }

    /// The original group no longer exists (only empty groups can be removed).
    fn removed(&self) -> bool {
        matches!(
            self.open("cgroup.events", OFlags::RDONLY),
            Err(e) if e == rustix::io::Errno::NOENT || e == rustix::io::Errno::NODEV
        )
    }

    /// Release the group once it is verified empty: remove it while its path
    /// still names it; a group moved away or already removed needs nothing.
    fn release(&self) -> bool {
        match self.populated() {
            Some(false) if self.at_path() => std::fs::remove_dir(&self.path).is_ok(),
            Some(false) => true,
            Some(true) => false,
            None => self.removed(),
        }
    }
}

/// A delegated cgroup subtree owned exclusively by this supervisor instance.
pub struct Delegated {
    root: PathBuf,
    launcher: PathBuf,
    /// (dev, inode) of the launcher executable recorded at start-up.
    launcher_id: (u64, u64),
    /// Canonical bubblewrap executable pinned at start-up.
    bwrap: PathBuf,
    /// The launcher opened at start-up; every launch executes this inode
    /// through `/proc/self/fd`, never a re-resolved path.
    launcher_file: std::fs::File,
    instance: String,
    next: u64,
    healthy: bool,
    /// Launchers whose exit could not be confirmed.
    orphans: Vec<Child>,
    /// Run groups that could not be emptied or removed; each keeps its
    /// directory descriptor.
    failed_groups: Vec<Group>,
}

fn random_hex(n: usize) -> Result<String, &'static str> {
    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|_| "entropy_unavailable")?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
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

fn wait_populated(group: &Group, want: bool, until: Instant) -> bool {
    loop {
        if group.populated() == Some(want) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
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

fn file_id(path: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

/// `--launch` mode: move into the run group, prepare the command, wait for
/// the barrier token on stdin (read byte by byte so the payload that follows
/// stays unread), re-check the absolute deadline, then exec the command.
/// Exit 94: seccomp filter, descriptor or watchdog preparation; 95: deadline
/// passed; 96: usage; 97: placement; 98: barrier; 99: exec.
/// `--watchdog` mode: sleep until the absolute CLOCK_MONOTONIC instant,
/// then kill the run group through `cgroup.kill`.
pub fn watchdog_main(args: &[String]) -> ! {
    let (Some(kill), Some(at)) = (
        args.first(),
        args.get(1).and_then(|d| d.parse::<u64>().ok()),
    ) else {
        std::process::exit(96)
    };
    loop {
        let now = monotonic_ns();
        if now >= at {
            break;
        }
        std::thread::sleep(Duration::from_nanos(at - now));
    }
    let _ = std::fs::write(kill, "1");
    std::process::exit(0)
}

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
    use std::os::unix::process::CommandExt;
    // Everything but the final check and `exec` happens before the barrier.
    // A seccomp placeholder becomes an inheritable memfd holding the filter;
    // the descriptor must stay open until `exec`.
    // Every launch is filtered: a command without the placeholder is refused.
    let mut argv: Vec<String> = args[3..].to_vec();
    if !argv.iter().any(|a| a == crate::seccomp::FD_PLACEHOLDER) {
        std::process::exit(LAUNCH_SECCOMP)
    }
    let Some(filter_fd) = filter_memfd() else {
        std::process::exit(LAUNCH_SECCOMP)
    };
    let raw = std::os::fd::AsRawFd::as_raw_fd(&filter_fd);
    for a in argv
        .iter_mut()
        .filter(|a| *a == crate::seccomp::FD_PLACEHOLDER)
    {
        *a = raw.to_string();
    }
    // Nothing but stdio and the filter crosses `exec`.
    if !cloexec_except(raw) {
        std::process::exit(LAUNCH_SECCOMP)
    }
    // An independent run-wide deadline that holds even if the supervisor
    // stalls: a watchdog in the run group (invisible from the sandbox's PID
    // namespace) kills the whole group shortly after the deadline. The
    // supervisor's own kill at the deadline normally removes it first.
    let kill = Path::new(procs).with_file_name("cgroup.kill");
    let watchdog = Command::new("/proc/self/exe")
        .arg("--watchdog")
        .arg(&kill)
        .arg(
            deadline
                .saturating_add(WATCHDOG_GRACE.as_nanos() as u64)
                .to_string(),
        )
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if watchdog.is_err() {
        std::process::exit(LAUNCH_SECCOMP)
    }
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    let mut token = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match rustix::io::read(rustix::stdio::stdin(), &mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) if token.len() < 8 => token.push(byte[0]),
            _ => std::process::exit(98),
        }
    }
    if token != b"go" {
        std::process::exit(98);
    }
    if monotonic_ns() >= deadline {
        std::process::exit(LAUNCH_EXPIRED);
    }
    let _ = command.exec();
    drop(filter_fd);
    std::process::exit(99)
}

/// Mark every descriptor above stdio except `keep` close-on-exec.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn cloexec_except(keep: i32) -> bool {
    const CLOSE_RANGE_CLOEXEC: libc::c_uint = 1 << 2;
    let range = |first: u32, last: u32| {
        // SAFETY: close_range with CLOSE_RANGE_CLOEXEC closes nothing; it only
        // sets FD_CLOEXEC, so no descriptor owned by Rust code is invalidated.
        first > last
            || unsafe {
                libc::syscall(
                    libc::SYS_close_range,
                    first as libc::c_uint,
                    last as libc::c_uint,
                    CLOSE_RANGE_CLOEXEC,
                )
            } == 0
    };
    keep >= 3 && range(3, keep as u32 - 1) && range(keep as u32 + 1, u32::MAX)
}

#[cfg(not(target_os = "linux"))]
fn cloexec_except(_: i32) -> bool {
    false
}

#[cfg(not(target_os = "linux"))]
fn filter_memfd() -> Option<std::os::fd::OwnedFd> {
    None
}

/// A memfd without `CLOEXEC`, positioned at 0, holding the seccomp program.
#[cfg(target_os = "linux")]
fn filter_memfd() -> Option<std::os::fd::OwnedFd> {
    use rustix::fs::{MemfdFlags, SeekFrom, memfd_create, seek};
    let bytes = crate::seccomp::program()?;
    let fd = memfd_create("blitz-seccomp", MemfdFlags::empty()).ok()?;
    let mut rest = &bytes[..];
    while !rest.is_empty() {
        match rustix::io::write(&fd, rest) {
            Ok(0) | Err(_) => return None,
            Ok(n) => rest = &rest[n..],
        }
    }
    seek(&fd, SeekFrom::Start(0)).ok()?;
    Some(fd)
}

impl Delegated {
    /// Take over the cgroup this process runs in, which must be a fresh,
    /// exclusively delegated subtree, and obtain positive evidence that
    /// `cgroup.kill` empties a populated group before reporting ready.
    /// `launcher` is the trusted executable implementing `--launch`; its
    /// identity is recorded now and every launch refuses a changed file.
    pub fn init(launcher: &Path, bwrap: &Path) -> Result<Self, &'static str> {
        let bwrap = std::fs::canonicalize(bwrap).map_err(|_| "bwrap_unavailable")?;
        if !std::fs::File::open(&bwrap).is_ok_and(|f| is_elf(&f)) {
            return Err("bwrap_unavailable");
        }
        let launcher = std::fs::canonicalize(launcher).map_err(|_| "launcher_unavailable")?;
        let launcher_id = file_id(&launcher).ok_or("launcher_unavailable")?;
        let launcher_file = std::fs::File::open(&launcher).map_err(|_| "launcher_unavailable")?;
        let held = launcher_file
            .metadata()
            .map(|m| (m.dev(), m.ino()))
            .map_err(|_| "launcher_unavailable")?;
        if held != launcher_id {
            return Err("launcher_changed");
        }
        if !is_elf(&launcher_file) {
            return Err("launcher_not_native");
        }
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
            launcher_id,
            launcher_file,
            bwrap,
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
        let group = Group::create(self.root.join(format!("probe-{}", self.instance)))
            .ok_or("kill_probe_failed")?;
        let result = (|| {
            let procs = group.path.join("cgroup.procs");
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
            while !group.contains(&pid) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            let evidence = group.contains(&pid)
                && group.populated() == Some(true)
                && group.kill()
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
        if !group.release() && result.is_ok() {
            return Err("kill_probe_failed");
        }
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
                // Through the retained descriptor: never a replacement group.
                let _ = g.kill();
                !g.release()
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
    pub fn run(&mut self, stage: &Stage, stdin: &[u8], limits: &Limits) -> Verdict {
        if !self.healthy() {
            return Verdict::ContainmentFailure("supervisor_unhealthy");
        }
        let now = monotonic_ns();
        if limits.deadline_ns > now.saturating_add(MAX_HORIZON.as_nanos() as u64) {
            return Verdict::Invalid("deadline_beyond_horizon");
        }
        let deadline = instant_at(limits.deadline_ns);
        if Instant::now() >= deadline {
            return Verdict::Deadline;
        }
        if limits.max_output == 0 || limits.max_output > MAX_OUTPUT {
            return Verdict::Invalid("max_output");
        }
        // Containment is built here, never taken from the caller.
        let Some(argv) = stage.argv(&self.bwrap) else {
            return Verdict::Invalid("stage");
        };
        if file_id(&self.launcher) != Some(self.launcher_id) {
            self.healthy = false;
            return Verdict::ContainmentFailure("launcher_changed");
        }
        self.next += 1;
        let Some(group) = Group::create(
            self.root
                .join(format!("run-{}-{}", self.instance, self.next)),
        ) else {
            return Verdict::ContainmentFailure("cgroup_create");
        };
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
            if !group.write(file, &value) {
                if !group.release() {
                    self.healthy = false;
                    self.failed_groups.push(group);
                }
                return Verdict::ContainmentFailure("cgroup_limits");
            }
        }
        let held = PathBuf::from(format!(
            "/proc/self/fd/{}",
            std::os::fd::AsRawFd::as_raw_fd(&self.launcher_file)
        ));
        let candidate = launch_and_wait(
            &held,
            &group,
            &argv,
            stdin,
            limits,
            deadline,
            &mut self.orphans,
        );
        if !group.kill()
            || !wait_populated(&group, false, Instant::now() + CLEANUP)
            || !group.release()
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

/// Capture at most `cap + 1` bytes, then keep draining to EOF so a writer
/// past the cap never sees EPIPE/SIGPIPE (which would change its status).
fn read_bounded<R: Read + Send + 'static>(r: R, cap: u64) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = r.take(cap + 1);
        let _ = limited.read_to_end(&mut buf);
        let _ = std::io::copy(&mut limited.into_inner(), &mut std::io::sink());
        let _ = tx.send(buf);
    });
    rx
}

fn launch_and_wait(
    launcher: &Path,
    group: &Group,
    argv: &[String],
    stdin: &[u8],
    limits: &Limits,
    deadline: Instant,
    orphans: &mut Vec<Child>,
) -> Verdict {
    let procs = group.path.join("cgroup.procs");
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
        if group.contains(&pid) {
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
        let killed = group.kill();
        let _ = child.kill();
        if !reap(&mut child) || !killed {
            orphans.push(child);
            return Verdict::ContainmentFailure("launcher_not_reaped");
        }
        return Verdict::Deadline;
    };
    // Close before draining so no descendant keeps the pipes open.
    let _ = group.kill();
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
    // A launcher that saw the deadline pass before `exec` (the supervisor's
    // clock agrees by now) or a barrier write cut off by it is a deadline.
    if Instant::now() >= deadline && (!wrote || status.code() == Some(LAUNCH_EXPIRED)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(ro: &[&str], binds: &[(&str, &str)], command: &[&str]) -> Stage {
        Stage {
            ro: ro.iter().map(PathBuf::from).collect(),
            binds: binds
                .iter()
                .map(|(s, d)| (PathBuf::from(s), PathBuf::from(d)))
                .collect(),
            command: command.iter().map(|c| (*c).to_owned()).collect(),
        }
    }

    #[test]
    fn stages_always_start_with_the_fixed_containment() {
        let argv = stage(
            &["/nix/store/x"],
            &[("/run/a", "/b")],
            &["/nix/store/x/bin/t", "--share-net"],
        )
        .argv(Path::new("/nix/store/bw/bin/bwrap"))
        .unwrap();
        assert_eq!(argv[0], "/nix/store/bw/bin/bwrap");
        assert_eq!(&argv[1..=CONTAINMENT.len()], CONTAINMENT.map(str::to_owned));
        // Caller-supplied words only appear after the command path.
        let cmd = argv.iter().position(|a| a == "/nix/store/x/bin/t").unwrap();
        assert_eq!(&argv[cmd..], ["/nix/store/x/bin/t", "--share-net"]);
        assert!(
            argv[..cmd].iter().filter(|a| a.starts_with("--")).all(|a| {
                CONTAINMENT.contains(&a.as_str()) || a == "--ro-bind" || a == "--chdir"
            })
        );
    }

    #[test]
    fn stages_refuse_relative_or_dotted_paths() {
        let bw = Path::new("/bin/bwrap");
        assert!(stage(&["nix/store"], &[], &["/t"]).argv(bw).is_none());
        assert!(stage(&["/nix/../etc"], &[], &["/t"]).argv(bw).is_none());
        assert!(stage(&[], &[("/a", "b")], &["/t"]).argv(bw).is_none());
        assert!(stage(&[], &[], &["t"]).argv(bw).is_none());
        assert!(stage(&[], &[], &[]).argv(bw).is_none());
    }
}

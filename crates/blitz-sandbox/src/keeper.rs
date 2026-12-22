//! The process outside that holds a sandbox: cgroups, bubblewrap, deadlines.
//!
//! It runs in a systemd scope of its own, so that the limits do not depend on
//! whoever asked for the sandbox. It ends when its standard input closes, and
//! the sandbox ends with it.
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, File, OpenOptions},
    io::{self, BufRead, Seek, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use rustix::{
    fs::{MemfdFlags, memfd_create},
    io::{FdFlags, fcntl_setfd},
};
use serde::{Deserialize, Serialize};

use crate::{
    disk::{self, Disk},
    entry::{COMMANDS, INSIDE, INSIDE_BIN, LOGS},
    seccomp,
    spec::{Exec, Mount, Outcome, Output, Spec, State},
    wire::{FromInit, ToInit, receive, send},
};

/// Space for the texts of all commands that run.
const COMMAND_BYTES: &str = "67108864";

/// From the client, one per line, after the line with the [`Spec`].
#[derive(Serialize, Deserialize)]
pub struct Request {
    pub number: u64,
    pub exec: Exec,
}

/// To the client, one per line. The first has number zero and means ready.
#[derive(Serialize, Deserialize)]
pub struct Response {
    pub number: u64,
    pub result: Result<Option<Outcome>, String>,
}

pub fn is_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn cgroup_name(id: &str) -> String {
    format!("command-{id}")
}

pub fn run() -> io::Result<()> {
    let mut lines = io::stdin().lock().lines();
    let spec: Spec = serde_json::from_str(&lines.next().unwrap_or(Ok(String::new()))?)?;
    let output = Arc::new(Mutex::new(io::stdout()));
    let answer = move |number, result: io::Result<Option<Outcome>>| -> io::Result<()> {
        let result = result.map_err(|e| e.to_string());
        let mut line = serde_json::to_vec(&Response { number, result })?;
        line.push(b'\n');
        let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
        output.write_all(&line)?;
        output.flush()
    };
    let sandbox = match Kept::start(&spec) {
        Ok(sandbox) => Arc::new(sandbox),
        Err(e) => return answer(0, Err(e)),
    };
    answer(0, Ok(None))?;
    for line in lines {
        let Request { number, exec } = serde_json::from_str(&line?)?;
        let (sandbox, answer) = (sandbox.clone(), answer.clone());
        std::thread::spawn(move || answer(number, sandbox.exec(&exec).map(Some)));
    }
    sandbox.kill()
}

#[derive(Default)]
struct Entry {
    started: Option<Instant>,
    ended: Option<Outcome>,
    peeked: Option<Output>,
    timed_out: bool,
    out_of_disk: bool,
    alone: bool,
}

struct Kept {
    group: PathBuf,
    init: UnixStream,
    entries: Mutex<HashMap<String, Entry>>,
    changed: Condvar,
    process: Mutex<Child>,
    /// Commands were killed for lack of space, and no later one has said so.
    disk_news: AtomicBool,
}

impl Kept {
    fn start(spec: &Spec) -> io::Result<Arc<Self>> {
        let scope = own_cgroup()?;
        let keeper = scope.join("keeper");
        fs::create_dir(&keeper)?;
        fs::write(keeper.join("cgroup.procs"), "0")?;
        fs::write(scope.join("cgroup.subtree_control"), "+memory +pids +cpu")?;
        let group = scope.join("sandbox");
        fs::create_dir(&group)?;
        let set = |name: &str, value: String| fs::write(group.join(name), value);
        set("memory.max", spec.limits.memory_bytes.to_string())?;
        set("memory.swap.max", "0".to_string())?;
        set("pids.max", spec.limits.processes.to_string())?;
        set("cpu.max", format!("{} 100000", spec.limits.cpus * 100_000))?;
        // Lets each command report its own lack of memory.
        set("cgroup.subtree_control", "+memory".to_string())?;
        let first = group.join("init");
        fs::create_dir(&first)?;

        let (init, inside) = UnixStream::pair()?;
        let (arguments, _files) = bubblewrap(spec)?;
        let process = Command::new(std::env::current_exe()?)
            .args(["blitz-enter", "outside"])
            .arg(first.join("cgroup.procs"))
            .arg(spec.limits.cpus.to_string())
            .arg("bwrap")
            .args(arguments)
            .stdin(OwnedFd::from(inside))
            .stdout(Stdio::null())
            .spawn()?;
        let sandbox = Arc::new(Self {
            group,
            init,
            entries: Mutex::default(),
            changed: Condvar::new(),
            process: Mutex::new(process),
            disk_news: AtomicBool::new(false),
        });
        match receive(&sandbox.init) {
            Ok((FromInit::Ready(facts), _)) if facts.contained() => {}
            Ok((FromInit::Ready(facts), _)) => {
                sandbox.kill()?;
                return Err(io::Error::other(format!("not contained: {facts:?}")));
            }
            Ok(_) => return Err(io::Error::other("unexpected first message")),
            Err(e) => return Err(io::Error::other(format!("bubblewrap failed: {e}"))),
        }
        std::thread::spawn({
            let sandbox = sandbox.clone();
            move || {
                while let Ok((message, _)) = receive(&sandbox.init) {
                    sandbox.note(message);
                }
                // Nothing can run any more, and the client must not wait for it.
                let _ = sandbox.kill();
                std::process::exit(1);
            }
        });
        if let Some(mut disk) = writable_disk(spec)? {
            let sandbox = sandbox.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(disk::POLL);
                    // Without a measurement nothing may go on.
                    if disk.is_exceeded().unwrap_or(true) {
                        sandbox.kill_commands();
                    }
                }
            });
        }
        Ok(sandbox)
    }

    /// Ends all commands and what they left running, but not the sandbox.
    fn kill_commands(&self) {
        let mut entries = self.lock();
        let mut killed = false;
        for (id, entry) in entries.iter_mut() {
            // The group is gone once nothing of the command runs.
            if fs::write(self.command_group(id).join("cgroup.kill"), "1").is_ok() {
                entry.out_of_disk = entry.ended.is_none();
                killed = true;
            }
        }
        if killed {
            self.disk_news.store(true, Ordering::Relaxed);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends every process of the sandbox and returns when none is left.
    fn kill(&self) -> io::Result<()> {
        fs::write(self.group.join("cgroup.kill"), "1")?;
        let mut process = self.process.lock().unwrap_or_else(PoisonError::into_inner);
        process.wait()?;
        while fs::read_to_string(self.group.join("cgroup.events"))?.contains("populated 1") {
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn command_group(&self, id: &str) -> PathBuf {
        self.group.join(cgroup_name(id))
    }

    fn note(&self, message: FromInit) {
        let mut entries = self.lock();
        let (id, state, exit, output) = match message {
            FromInit::Ready(_) => return,
            FromInit::Peeked { id, output } => {
                if let Some(entry) = entries.get_mut(&id) {
                    entry.peeked = Some(output);
                }
                self.changed.notify_all();
                return;
            }
            FromInit::Ended { id, exit, output } => (id, State::Ended, Some(exit), output),
            FromInit::NotStarted { id, reason } => {
                let bytes = reason.len() as u64;
                let output = Output {
                    head: reason,
                    bytes,
                    ..Output::default()
                };
                (id, State::NotStarted, None, output)
            }
        };
        let group = self.command_group(&id);
        let Some(entry) = entries.get_mut(&id) else {
            return;
        };
        if entry.alone {
            let _ = fs::write(group.join("cgroup.kill"), "1");
        }
        let events = fs::read_to_string(group.join("memory.events")).unwrap_or_default();
        let killed = events.lines().find_map(|l| l.strip_prefix("oom_kill "));
        entry.ended = Some(Outcome {
            state,
            exit,
            timed_out: entry.timed_out,
            out_of_memory: killed.is_some_and(|n| n != "0"),
            out_of_disk: entry.out_of_disk || self.disk_news.swap(false, Ordering::Relaxed),
            ms: since(entry.started),
            output,
        });
        // Succeeds only when nothing was left running.
        let _ = fs::remove_dir(group);
        self.changed.notify_all();
    }

    fn exec(&self, exec: &Exec) -> io::Result<Outcome> {
        let id = &exec.id;
        if !is_id(id) {
            return Err(io::Error::other("bad id"));
        }
        let mut entries = self.lock();
        if !entries.contains_key(id) {
            let entry = Entry {
                started: Some(Instant::now()),
                alone: exec.alone,
                ..Entry::default()
            };
            entries.insert(id.clone(), entry);
            if let Err(e) = self.start_command(exec) {
                entries.remove(id);
                return Err(e);
            }
        }
        let asked = Instant::now();
        let deadline = |ms: Option<u64>| ms.map(|ms| asked + Duration::from_millis(ms));
        let (mut yields, mut kills) = (deadline(exec.yield_after_ms), deadline(exec.kill_after_ms));
        loop {
            let Some(entry) = entries.get_mut(id) else {
                return Err(io::Error::other("unknown command"));
            };
            if let Some(outcome) = &entry.ended {
                return Ok(outcome.clone());
            }
            if let Some(output) = entry.peeked.take() {
                return Ok(Outcome {
                    state: State::Running,
                    exit: None,
                    timed_out: false,
                    out_of_memory: false,
                    out_of_disk: false,
                    ms: since(entry.started),
                    output,
                });
            }
            let now = Instant::now();
            if kills.is_some_and(|at| at <= now) {
                kills = None;
                entry.timed_out = true;
                fs::write(self.command_group(id).join("cgroup.kill"), "1")?;
            }
            if yields.is_some_and(|at| at <= now) {
                yields = None;
                send(&self.init, &ToInit::Peek { id: id.clone() }, &[])?;
            }
            let next = [yields, kills].into_iter().flatten().min();
            entries = match next {
                None => self
                    .changed
                    .wait(entries)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(at) => {
                    let left = at.saturating_duration_since(now);
                    let waited = self.changed.wait_timeout(entries, left);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
            };
        }
    }

    /// Called with the entries locked, which also keeps messages in order.
    fn start_command(&self, exec: &Exec) -> io::Result<()> {
        let group = self.command_group(&exec.id);
        fs::create_dir(&group)?;
        let procs = OpenOptions::new()
            .write(true)
            .open(group.join("cgroup.procs"))?;
        let text = memory_file(exec.command.as_bytes())?;
        let start = ToInit::Start {
            id: exec.id.clone(),
        };
        send(&self.init, &start, &[procs.as_fd(), text.as_fd()])
    }
}

fn writable_disk(spec: &Spec) -> io::Result<Option<Disk>> {
    let writable = spec.mounts.iter().filter_map(|mount| match mount {
        Mount::ReadWrite { from, .. } => Some(from.clone()),
        _ => None,
    });
    let writable: Vec<PathBuf> = writable.collect();
    if writable.is_empty() {
        return Ok(None);
    }
    Disk::new(writable, spec.limits.disk_bytes).map(Some)
}

fn since(started: Option<Instant>) -> u64 {
    let ms = started.map_or(0, |at| at.elapsed().as_millis());
    u64::try_from(ms).unwrap_or(u64::MAX)
}

fn own_cgroup() -> io::Result<PathBuf> {
    let text = fs::read_to_string("/proc/self/cgroup")?;
    let path = text.lines().find_map(|l| l.strip_prefix("0::/"));
    let path = path.ok_or_else(|| io::Error::other("cgroup v2 is required"))?;
    Ok(Path::new("/sys/fs/cgroup").join(path))
}

fn memory_file(content: &[u8]) -> io::Result<File> {
    let mut file = File::from(memfd_create("blitz", MemfdFlags::CLOEXEC)?);
    file.write_all(content)?;
    file.rewind()?;
    Ok(file)
}

/// The arguments for bubblewrap and the files they name by descriptor.
fn bubblewrap(spec: &Spec) -> io::Result<(Vec<String>, Vec<File>)> {
    let mut files = Vec::new();
    let mut pass = |content: &[u8]| -> io::Result<String> {
        let file = memory_file(content)?;
        // bubblewrap closes it before it starts anything inside.
        fcntl_setfd(&file, FdFlags::empty())?;
        let number = file.as_raw_fd().to_string();
        files.push(file);
        Ok(number)
    };
    let text = |path: &Path| {
        let path = path.to_str().map(str::to_string);
        path.ok_or_else(|| io::Error::other("a path is not UTF-8"))
    };
    let mut args: Vec<String> = [
        "--unshare-all",
        "--unshare-user",
        "--unshare-cgroup",
        "--die-with-parent",
        "--new-session",
        "--as-pid-1",
        "--clearenv",
        "--cap-drop",
        "ALL",
        "--hostname",
        "sandbox",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
    ]
    .map(String::from)
    .to_vec();
    let mut add = |parts: &[&str]| args.extend(parts.iter().map(ToString::to_string));
    for mount in &spec.mounts {
        match mount {
            Mount::ReadOnly { from, to } => add(&["--ro-bind", &text(from)?, &text(to)?]),
            Mount::ReadWrite { from, to } => add(&["--bind", &text(from)?, &text(to)?]),
            Mount::Memory { to, bytes } => {
                add(&["--size", &bytes.to_string(), "--tmpfs", &text(to)?]);
            }
            Mount::Text { to, text: content } => {
                add(&["--ro-bind-data", &pass(content.as_bytes())?, &text(to)?]);
            }
        }
    }
    add(&["--size", &spec.log_bytes.to_string(), "--tmpfs", LOGS]);
    add(&["--size", COMMAND_BYTES, "--tmpfs", COMMANDS]);
    let kib = spec.limits.memory_bytes / 1024;
    let memory = format!(
        "MemTotal: {kib} kB\nMemFree: {kib} kB\nMemAvailable: {kib} kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n"
    );
    add(&["--ro-bind-data", &pass(memory.as_bytes())?, "/proc/meminfo"]);
    let own = std::env::current_exe()?;
    for library in own_libraries()? {
        let library = text(&library)?;
        add(&["--ro-bind", &library, &library]);
    }
    add(&["--ro-bind", &text(&own)?, INSIDE]);
    add(&["--symlink", INSIDE, &format!("{INSIDE_BIN}/job")]);
    for (name, value) in &spec.env {
        add(&["--setenv", name, value]);
    }
    add(&["--chdir", &text(&spec.directory)?]);
    let filter = pass(&seccomp::program(spec.loopback))?;
    add(&["--seccomp", &filter, "--", INSIDE, "blitz-init"]);
    add(&[&spec.output_bytes.to_string()]);
    args.extend(spec.shell.iter().cloned());
    Ok((args, files))
}

/// What this executable needs to run inside: nothing if it is linked
/// statically, otherwise the libraries it has loaded now. Whole packages are
/// taken from a Nix store, because the loader follows links in them.
fn own_libraries() -> io::Result<BTreeSet<PathBuf>> {
    let own = std::env::current_exe()?;
    let maps = fs::read_to_string("/proc/self/maps")?;
    let files = maps.lines().filter_map(|l| l.find('/').map(|at| &l[at..]));
    Ok(files
        .map(PathBuf::from)
        .filter(|file| *file != own && file.is_file())
        .map(|file| match file.strip_prefix("/nix/store") {
            Ok(rest) => Path::new("/nix/store").join(rest.iter().next().unwrap_or_default()),
            Err(_) => file,
        })
        .collect())
}

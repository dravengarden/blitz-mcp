use blitz_protocol::Error;
use command_fds::{CommandFdExt, FdMapping};
use std::{
    ffi::OsString,
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

/// Classic BPF from the TypeScript package, whose tests interpret and probe it.
const FILTER: Option<&[u8]> = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some(include_bytes!("embedded/seccomp-x86_64.bpf"))
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    Some(include_bytes!("embedded/seccomp-aarch64.bpf"))
} else {
    None
};
const FILTER_FD: i32 = 3;
const JOIN: &str = r#"echo 0 > "$1" && shift && exec "$@""#;

/// Limits of each program, enforced by the kernel with a cgroup.
#[derive(Clone, Debug)]
pub struct CgroupLimits {
    /// Absolute path of a delegated cgroup v2 directory without processes of its
    /// own, for example `/sys/fs/cgroup/system.slice/my-server.service` for a
    /// systemd service with `Delegate=yes` and `DelegateSubgroup=server`. The
    /// server must be in a cgroup below it.
    pub parent: PathBuf,
    /// Hard limit for the whole program, including V8 and buffers. At least 64 MiB.
    pub memory_bytes: u64,
    /// Processes and threads, at least 16. Node.js itself needs about a dozen; 64
    /// is a good value.
    pub max_processes: u32,
}

/// Runs the process of a [`NodeRunner`](crate::NodeRunner) under bubblewrap: in new
/// Linux user, mount, PID, network, IPC, UTS and cgroup namespaces, with a
/// read-only file system, no capabilities and a seccomp filter. Supports `x86_64`
/// and `aarch64`.
///
/// The filter lists what is refused, so the rest of the kernel stays reachable.
/// For programs from a determined adversary prefer a virtual machine.
#[derive(Clone, Debug)]
pub struct BwrapSandbox {
    bwrap: PathBuf,
    read_only_paths: Vec<PathBuf>,
    filter: &'static [u8],
    limits: Option<CgroupLimits>,
}

impl BwrapSandbox {
    /// Use bubblewrap at an absolute path. Programs can read those of
    /// `/nix/store`, `/usr`, `/lib` and `/lib64` that exist, which hold the shared
    /// libraries of Node.js.
    ///
    /// # Errors
    /// Fails for a relative path or an unsupported platform.
    pub fn new(bwrap: impl Into<PathBuf>) -> Result<Self, Error> {
        let bwrap = bwrap.into();
        if !bwrap.is_absolute() {
            return Err(Error::new("invalid_path"));
        }
        Ok(Self {
            bwrap,
            read_only_paths: ["/nix/store", "/usr", "/lib", "/lib64"]
                .into_iter()
                .map(PathBuf::from)
                .filter(|path| path.exists())
                .collect(),
            filter: FILTER.ok_or(Error::new("unsupported_platform"))?,
            limits: None,
        })
    }

    /// Replace the host paths that programs can read, besides Node.js itself.
    /// Never list a path that holds secrets.
    ///
    /// # Errors
    /// Fails for a relative path.
    pub fn read_only_paths(
        mut self,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> Result<Self, Error> {
        self.read_only_paths = paths.into_iter().collect();
        if self.read_only_paths.iter().all(|path| path.is_absolute()) {
            Ok(self)
        } else {
            Err(Error::new("invalid_path"))
        }
    }

    /// Limit the memory and processes of each program. Without this a program can
    /// exhaust the memory of the host.
    ///
    /// # Errors
    /// Fails for a limit that is too low, or if the cgroup is not delegated.
    pub fn limits(mut self, limits: CgroupLimits) -> Result<Self, Error> {
        if !limits.parent.is_absolute() {
            return Err(Error::new("invalid_path"));
        }
        if limits.memory_bytes < 64 * 1024 * 1024 || limits.max_processes < 16 {
            return Err(Error::new("invalid_limits"));
        }
        fs::write(
            limits.parent.join("cgroup.subtree_control"),
            "+memory +pids",
        )
        .map_err(|_| Error::new("cgroup_not_delegated"))?;
        self.limits = Some(limits);
        Ok(self)
    }

    /// The sandboxed command, and the cgroup to remove after it has ended.
    pub(crate) fn command(
        &self,
        program: &Path,
        args: impl IntoIterator<Item = OsString>,
    ) -> io::Result<(Command, Option<Cgroup>)> {
        // bwrap refuses to mount over a symbolic link.
        let program = &program.canonicalize()?;
        // Smaller than the buffer of a pipe, so that this does not block.
        let (filter, mut writer) = io::pipe()?;
        writer.write_all(self.filter)?;
        drop(writer);
        let cgroup = self.limits.as_ref().map(Cgroup::create).transpose()?;
        let mut command = if let Some(cgroup) = &cgroup {
            // Join before bwrap starts, so that no process is ever outside.
            let mut command = Command::new("/bin/sh");
            command
                .args(["-c", JOIN, "sh"])
                .arg(cgroup.0.join("cgroup.procs"))
                .arg(&self.bwrap);
            command
        } else {
            Command::new(&self.bwrap)
        };
        command.args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--cap-drop",
            "ALL",
        ]);
        for path in self.read_only_paths.iter().chain([program]) {
            command.arg("--ro-bind").args([path, path]);
        }
        command
            .args(["--proc", "/proc", "--remount-ro", "/", "--seccomp"])
            .arg(FILTER_FD.to_string())
            .arg("--")
            .arg(program)
            .args(args)
            .fd_mappings(vec![FdMapping {
                parent_fd: filter.into(),
                child_fd: FILTER_FD,
            }])
            .map_err(io::Error::other)?;
        Ok((command, cgroup))
    }
}

/// The cgroup of one program.
pub(crate) struct Cgroup(PathBuf);

impl Cgroup {
    fn create(limits: &CgroupLimits) -> io::Result<Self> {
        let path = limits
            .parent
            .join(format!("blitz-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path)?;
        let group = Self(path);
        if let Err(error) = group.set(limits) {
            // Nothing has joined it yet.
            let _ = fs::remove_dir(&group.0);
            return Err(error);
        }
        Ok(group)
    }

    fn set(&self, limits: &CgroupLimits) -> io::Result<()> {
        let set = |name: &str, value: String| fs::write(self.0.join(name), value);
        set("memory.max", limits.memory_bytes.to_string())?;
        set("memory.oom.group", "1".into())?;
        set("pids.max", limits.max_processes.to_string())?;
        // The file is absent on a kernel without swap accounting.
        if self.0.join("memory.swap.max").exists() {
            set("memory.swap.max", "0".into())?;
        }
        Ok(())
    }

    /// Kill what is left and remove the group.
    pub(crate) async fn remove(self) {
        // The kernel empties a killed group asynchronously.
        for _ in 0..100 {
            match fs::remove_dir(&self.0) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {}
                _ => return,
            }
            // Fails if the group is already empty; the next attempt tells.
            let _ = fs::write(self.0.join("cgroup.kill"), "1");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

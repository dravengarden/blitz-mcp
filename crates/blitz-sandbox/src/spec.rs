use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

/// Something visible inside the sandbox. Nothing else of the host is.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mount {
    /// A host path that cannot be changed from inside.
    ReadOnly {
        /// Path on the host. It is trusted: symbolic links are followed.
        from: PathBuf,
        /// Path inside.
        to: PathBuf,
    },
    /// A host path that can be changed from inside.
    ReadWrite {
        /// Path on the host. It is trusted: symbolic links are followed.
        from: PathBuf,
        /// Path inside.
        to: PathBuf,
    },
    /// An empty directory in memory. It counts towards the memory limit.
    Memory {
        /// Path inside.
        to: PathBuf,
        /// Size limit.
        bytes: u64,
    },
    /// A read-only file with the given text.
    Text {
        /// Path inside.
        to: PathBuf,
        /// The content.
        text: String,
    },
}

/// Limits for everything in the sandbox together.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Limits {
    /// Memory, including files in memory. There is no swap.
    pub memory_bytes: u64,
    /// Disk space for all [`Mount::ReadWrite`] directories together, with what
    /// is in them at the start. It is measured, not enforced by the kernel, so
    /// a fast writer gets somewhat further before it is killed.
    pub disk_bytes: u64,
    /// Processes and threads.
    pub processes: u32,
    /// Whole CPUs. The sandbox also sees only this many.
    pub cpus: u32,
    /// Seconds until systemd ends the sandbox, whatever else happens.
    pub lifetime_secs: u64,
}

/// What a sandbox consists of.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Spec {
    /// Applied in this order.
    pub mounts: Vec<Mount>,
    /// The whole environment. Nothing is inherited from the host.
    pub env: BTreeMap<String, String>,
    /// Where commands start.
    pub directory: PathBuf,
    /// The program that runs a command file, for example `/bin/bash -l`.
    pub shell: Vec<String>,
    /// Allow internet sockets. They reach only the sandbox's own loopback,
    /// because there is no network in any case.
    pub loopback: bool,
    /// Limits for the sandbox.
    pub limits: Limits,
    /// Space for the logs of commands, in memory.
    pub log_bytes: u64,
    /// The most output that a result carries. The log has the rest.
    pub output_bytes: usize,
}

/// One command.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Exec {
    /// Letters, digits, `-` and `_`, at most 64. Asking twice for the same id
    /// returns the state of the first command and never runs it again.
    pub id: String,
    /// Text for the shell.
    pub command: String,
    /// Return after this time and let the command continue.
    pub yield_after_ms: Option<u64>,
    /// Kill the command and all it started after this time.
    pub kill_after_ms: Option<u64>,
    /// Kill what the command left running once it has ended.
    pub alone: bool,
}

/// Whether a command has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It continues in the background.
    Running,
    /// It ended by itself or was killed.
    Ended,
    /// It could not be started.
    NotStarted,
}

/// Output of a command, both streams in one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    /// All of it, or its beginning if `tail` is present.
    pub head: String,
    /// The end, when the middle was left out.
    pub tail: Option<String>,
    /// Size of the whole log.
    pub bytes: u64,
    /// There is no space left for logs, so output may be missing.
    pub full: bool,
}

/// What is known about a command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    /// Whether it has ended.
    pub state: State,
    /// Exit code, or 128 plus the signal, as a shell reports it.
    pub exit: Option<i32>,
    /// The kill deadline was reached.
    pub timed_out: bool,
    /// The kernel killed a process of the command for lack of memory.
    pub out_of_memory: bool,
    /// Since the last result, everything that ran was killed because the files
    /// took too much disk space. They are still there and can be removed.
    pub out_of_disk: bool,
    /// Time since the start.
    pub ms: u64,
    /// Output so far.
    pub output: Output,
}

# blitz-sandbox

A persistent Linux sandbox for commands that nobody has reviewed. It keeps its
files and background processes from one command to the next, until it is dropped.

```rust,no_run
use blitz_sandbox::{Exec, Limits, Mount, Sandbox, Spec};
use std::{collections::BTreeMap, path::Path};

let spec = Spec {
    mounts: vec![
        Mount::ReadOnly { from: "/usr".into(), to: "/usr".into() },
        Mount::Memory { to: "/work".into(), bytes: 64 << 20 },
    ],
    env: BTreeMap::from([("PATH".into(), "/usr/bin:/run/blitz/bin".into())]),
    directory: "/work".into(),
    shell: vec!["/usr/bin/bash".into()],
    loopback: true,
    limits: Limits { memory_bytes: 1 << 30, disk_bytes: 1 << 30, processes: 256, cpus: 2, lifetime_secs: 3600 },
    log_bytes: 64 << 20,
    output_bytes: 20_000,
};
let sandbox = Sandbox::open(Path::new("blitz-sandbox"), &spec)?;
let result = sandbox.exec(Exec {
    id: "1".into(),
    command: "echo hello > file; cat file".into(),
    kill_after_ms: Some(10_000),
    ..Exec::default()
})?;
assert_eq!(result.output.head, "hello\n");
# Ok::<(), blitz_sandbox::Error>(())
```

## What contains a command

| Layer | Does |
| --- | --- |
| bubblewrap | New namespaces: only the listed files, no network, no capabilities, no host processes |
| cgroup v2 | One group for the sandbox with memory, process and CPU limits, one inside it for each command |
| seccomp | Denies kernel interfaces that ordinary programs do not need |

The first process inside reports its own state before any command runs. If the
filter, the namespaces or the dropped capabilities are missing, `open` fails.

It shares the kernel with the host. That is enough against mistakes and ordinary
misuse. For code that attacks the kernel, use a virtual machine.

## Commands

- `kill_after_ms` ends a command with everything it started, and nothing else.
- `yield_after_ms` returns while the command continues. `job status`, `job wait
  <id>` and `job cancel <id>` work inside, if `/run/blitz/bin` is in `PATH`.
- `/out/<id>/log` holds the whole output, `/out/<id>/exit` the exit code. Results
  carry the beginning and the end.
- The same `id` never runs twice. Asking again returns the state of the first.
- Everything that comes out of a sandbox is untrusted.

## Requirements

Linux on x86-64 or aarch64, cgroup v2, a systemd user session, and `bwrap` and
`systemd-run` in `PATH`. On other systems the crate is empty. A dynamically
linked helper needs its libraries at paths that the mounts leave free, as in a
Nix store. Otherwise link it statically.

## Disk space

The files in `ReadWrite` mounts share a limit, `disk_bytes`. An ordinary user can
set no quota, so the size is measured, up to four times a second. Beyond the limit
all commands are killed and the result says so. The files stay, and a command that
removes some can run. A fast writer gets further than the limit before it is
noticed. Space of deleted files that are still open is not counted, but commands
are also killed when less than a fiftieth of the file system is free.

# blitz-sandbox

Program sandbox for the lean read profile (P1, development mode only).

## Architecture

- **Supervisor** (`blitz-supervisor`): started through `systemd-run --user
  --scope -p Delegate=yes --slice=blitz.slice` in a fresh delegated cgroup v2
  subtree outside the caller's cgroup. At start it requires exclusive
  ownership of that subtree and obtains positive evidence that `cgroup.kill`
  alone empties a populated group. A launcher whose exit cannot be confirmed
  is retained and makes the supervisor refuse further runs; cleanup of
  retained launchers and groups is retried on a timer, independent of
  control traffic (control lines are read on their own thread). Each run
  group is held by a directory descriptor: kills and state reads go through
  it, so a retried kill never reaches a replacement group, and a directory
  is removed only while its path still names the same inode. The launcher
  executable (passed explicitly to `Delegated::init`; `blitz-supervisor`
  passes itself) is pinned by device and inode at start-up, and a changed
  file refuses launches. It is the only launcher of program
  processes: per run it creates a cgroup with memory (no swap), pids and CPU
  limits and fixes a monotonic deadline; a launcher moves itself into the run
  cgroup and waits on a barrier that the supervisor releases only after
  observing it there. Input, output and exit are handled concurrently against
  the deadline; the group is killed and verified empty before the single
  verdict, and `completed` requires the deadline not to have passed at that
  moment. A group that cannot be emptied makes the supervisor refuse further
  runs. Control frames are size-bounded. A valid request whose deadline has
  already elapsed gets the `deadline` verdict, and a launcher that sees the
  deadline pass before `exec` exits with a dedicated status that also maps to
  `deadline`. Deadlines beyond the shared 600 s horizon are refused by both
  `Runtime::run` and `Delegated::run`.
- **Runtime**: one absolute deadline covers the source check or TS stripping
  (esbuild, for JS too) and execution (`workerd test`), and the runtime
  re-checks it before releasing anything. Both stages run inside bubblewrap
  with every namespace unshared, capabilities dropped, and only the tools'
  `nix-store -qR` closures, the run files and the broker socket mounted
  read-only; without a closure the runtime refuses to start. Supervisor
  replies are size-bounded and awaited with a deadline. The runtime never
  kills its supervisor: on shutdown or a lost reply it closes the control
  channel, reaps it on a detached thread, and the supervisor finishes
  cleanup of anything it retained before exiting. Entropy failures surface
  as `runtime_unavailable`. Run directories are created
  exclusively with mode 0700 under a private root; files are 0600 and created
  with `create_new`.
- **Three workerd isolates**: `program` (untrusted; only a `GATEWAY`
  binding; validates native values into a null-prototype snapshot and
  serializes it with its own writer and intrinsics captured before program
  code runs, so no prototype hook can alter what is sent), `gateway` (trusted; broker
  binding and both direction secrets; forwards request bytes unchanged under
  a MAC binding its call id; verifies signed replies over exact bytes; reads
  bodies with byte limits; records broker-issued error codes) and `runner`
  (trusted; builds the single nonce-tagged terminal envelope from a closed set
  of shapes; native-validation codes may come from the program, every other
  code needs evidence that the gateway received or decided it). Global outbound is a
  network service with no allowed destinations.
- **Broker**: at most 8 concurrent connections with an absolute
  per-connection deadline, bounded headers and body, constant-time HMAC over
  `call \n body` (unauthenticated framing gets no signed reply), call ids
  retired on first authenticated use, one strict parse of the original bytes,
  read operations only, input grammar validated over a borrowed tree with a
  typed segment stack under a work budget (`*` matches array items only;
  a grammar-declared pointer admits only the grammar's type or null, never
  a boolean, array or object, whatever the schema allows; deadline checked
  during traversal) and schema validation sharing one metered work
  allowance and the call deadline (`anyOf` stops at the first match;
  `uniqueItems` keys are charged while built and the scan stops at the first
  duplicate); admission eligibility and
  the run's single in-flight slot first, then a fresh `Handler::authorize`
  decision bound to the run's session `Grant` (session, revision, scopes;
  the effective scope is intersected with the grant) under the call
  deadline, then the reservation (deadline re-checked under the accounting
  lock; fail-closed; every refusal releases the slot; the scope and the
  grant's session and revision reach the handler in `CallContext`), at most
  one call in flight per run (so aggregate backend time stays within the
  run horizon *if the adapter honors its call deadline*: a synchronous
  handler cannot be interrupted, and `PendingUntil` may name an expiry past
  the run deadline; either keeps the slot and the run unpublishable instead),
  exact per-call row/byte
  reservations (refused when unusable), deadlines from ingress, late results
  suppressed, output depth/size/grammar/schema checks (late or row-exceeding
  results are refused before any traversal; size is counted against the
  reservation without buffering; grammar patterns use typed segments, so `*`
  matches array items only), usage settled once (overruns debited
  conservatively; a value is withheld if settlement fails or accounting is
  poisoned; an oversized result charges the whole reservation and closes
  byte spending for the run), `Done { rows, bytes }`/`PendingUntil`/`Unknown`
  failure settlement (failed reads are charged the bytes they read), admission
  closed before final accounting. Value replies carry their absolute
  wall-clock expiry (`expires_at_ms`) inside the signed body; the gateway
  refuses an expired value after verifying the complete body, and a signed
  `x-blitz-expires` header classifies a transfer cut off at the deadline as
  `deadline_exceeded`. Handler error codes outside a fixed list (which
  includes `result_too_large` for deterministic overruns) become
  `backend_error`.

## Self-checks and mode

Start-up checks: cgroup delegation and kill probe (a process blocked on a
supervisor-owned pipe must die by SIGKILL through `cgroup.kill` alone),
closure-limited mounts (required), and egress. Confirmed reachability or a failed
probe (any listener, connect, accept or non-blocking setup error, or a final
accept that is not `WouldBlock`) refuses start-up in every mode; only a
missing positive control (no non-loopback address) is tolerated, and only in
`Mode::Dev`. Egress is denied when a listener on the host's non-loopback address
must be reachable from the host (positive control) yet unreachable from the
sandbox, a loopback listener must be unreachable too, and neither may see a
connection.

Every sandboxed process runs under a seccomp-BPF filter (`src/seccomp.rs`).
The trusted launcher builds the program, hands it to bubblewrap as an
inheritable memfd (`--seccomp FD`), and bubblewrap installs it with
`no_new_privs` after its own setup and immediately before `exec`. The policy
is default-allow with a fixed denylist of kernel surface a read program never
needs: a foreign syscall ABI (other `AUDIT_ARCH`, x32) kills the process;
namespace, mount, module, keyring, `bpf`, `perf_event_open`, `io_uring`,
`ptrace`, `process_vm_*`, `userfaultfd`, clock-setting and similar calls fail
with `EPERM`; `clone` with any namespace flag fails with `EPERM` and `clone3`
with `ENOSYS`; `socket` and `socketpair` outside `AF_UNIX` fail with
`EAFNOSUPPORT` (so native code has no inet or netlink sockets at all); native
AIO (`io_setup`) fails with `ENOSYS`; `ioctl` `TIOCSTI`/`TIOCLINUX` and any
non-query `personality` fail with `EPERM`. Filters exist only for audited
ABIs (little-endian LP64 Linux on x86-64 and aarch64); elsewhere the runtime
refuses to start.

The filter is required at every layer: callers describe a *stage*
(read-only mounts and a command), and only the supervisor builds the
bubblewrap command line: the bubblewrap inode opened (and checked to be a native ELF
executable) at supervisor start and executed through an inherited
descriptor, then a fixed option prefix (all namespaces with user and cgroup mandatory,
`--die-with-parent`, `--new-session`, `--clearenv`, `--cap-drop ALL`,
`--seccomp`, private `/proc`, `/dev`, `/tmp`), then only `--ro-bind` mounts,
then the command, which bubblewrap never parses. The supervisor authorizes
every mount: tool mounts must be canonical paths strictly inside the Nix
store, binds may only place run files from inside the run root at
`/run/blitz` or `/sock/broker.sock`, or the host CA bundle at its fixed
path, and the command must come from a mounted closure.
The launcher refuses to `exec` without building the filter. At start-up the runtime requires positive evidence that *this* filter is
in force: the sandboxed compiler embeds its own `/proc/self/status`, which
must report filter mode with exactly one more filter than the thread that
spawned the supervisor (filters are per thread, inherited and stacked, so an
inherited host or container filter cannot satisfy the check). Without it the runtime refuses to start in
every mode.

The launcher also marks every descriptor except stdio and the filter memfd
close-on-exec. Before each launch the supervisor starts a watchdog in its
own cgroup (outside the run's limits and OOM domain) that holds the run
group's `cgroup.kill` through a descriptor opened from the held group
directory, and waits for it to report armed; it sleeps until an absolute
CLOCK_MONOTONIC instant two seconds after the deadline and then kills the
group (retrying), so a stalled or dead supervisor cannot leave a payload
running. The supervisor kills it after the run. The launcher is executed through a descriptor opened at supervisor
start-up rather than a re-resolved path; launcher and bubblewrap must be
native ELF executables.

Every run directory holds a marked `lease` file locked (`flock`) by its
owner for the run's life. Before every run and at start-up the runtime
removes run directories whose lease is marked and unlocked (the kernel drops
the lock when the owner dies), and nothing else; the lease is removed last,
so an interrupted removal is retried. `run_root` must be a directory
dedicated to Blitz. Run directories created by versions before leases have
no lease and must be removed offline once.

`Mode::Production` requires a delegated cgroup, denied egress (a positive
control) and the observed filter.

## Not yet guaranteed (provisional)

- The stalled-supervisor watchdog is not covered by an automated test (it
  needs a supervisor stopped mid-run).
- The egress positive control is the source address of a route to a
  documentation prefix (IPv4, then IPv6); a host whose usable address has
  no such route is treated as having no control (`Inconclusive`, refused in
  production).
- A directory left by a crash between its creation and its lease being
  locked carries no lease and is never swept (it holds no run files yet).
- The seccomp probe proves that exactly one filter was added inside the
  sandbox, not which policy it holds; the policy's content rests on the
  trusted launcher building it.
- Runtime-wide backend permits (`PendingUntil`, `Unknown`) live in the
  process: a replacement runtime keeps them only via `start_shared` with the
  same `Capacity`, and they are lost if the process dies while remote work
  continues.
- Signed reply expiry is wall-clock based: a backward step of the host clock
  after signing can let a buffered reply pass the gateway check after its
  monotonic operation deadline.
- Compilation and execution are two supervisor requests with separate
  verdicts under one shared absolute deadline; there is no single
  supervisor-owned terminal verdict for the logical run.
- The per-run broker keys and terminal nonce are in `config.capnp`, which
  the native workerd process reads. A native compromise of workerd (a V8
  sandbox escape) inside otherwise intact outer containment can therefore
  authenticate same-run broker requests and forge the terminal envelope; the
  gateway and runner are isolates, not separate processes. Broker-side
  checks (grammar, schema, budgets, grants) still apply to every request.
- The seccomp policy is a denylist, not an allowlist derived from workerd's
  actual syscall profile; it narrows kernel attack surface but does not
  prove the remaining allowed set minimal.

- Gates for delayed launch, delayed timer, caller loss, supervisor loss and
  overlapping supervisor generations are not yet automated tests. The run
  deadline is one absolute CLOCK_MONOTONIC instant shared by runtime and
  supervisor and re-checked at barrier release and before result release.
- If the supervisor process itself dies, a running run relies on
  bubblewrap's parent-death signal and the launcher's barrier EOF; there is no
  independent owner that records the verdict or cleans up afterwards. (A
  supervisor that merely stops answering is not killed; it keeps ownership.)
- `Handler::authorize` cannot be interrupted: a hook that ignores its
  deadline holds its run's slot and a connection permit until it returns
  (its late decision is refused).
- `Handler::call` cannot be interrupted either: the run's aggregate backend
  time is bounded by the run horizon only if the adapter honors
  `CallContext::deadline` and reports a `PendingUntil` expiry within it.
- Authorization is decided at admission; a revocation between `authorize`
  and the handler's backend access is not re-checked by the broker (the
  handler sees the scope and may re-check).
- The core digest path (`blitz-core` ingest) still matches a `*` pattern
  segment against object keys; the broker's own input validation does not.
- Handlers materialize a result before the broker checks its size; adapters
  must honor `CallContext` limits. The broker itself never allocates a second
  copy to size it.
- The launch barrier shares the launcher's stdin (one `go` line, then the
  payload); the trusted launcher reads it byte by byte from the raw file
  descriptor, prepares the command before the barrier and re-checks the
  absolute deadline immediately before `exec`. Check and `exec` are not
  atomic: a scheduling pause between them can still start a command just
  after the deadline (the supervisor then kills the group at the deadline).
- The gateway's expiry check uses workerd's `Date.now()`, which advances only
  at I/O boundaries, and the host's wall clock; it assumes both share one
  clock (same host, no time namespace).
- Handler work without completion evidence (`Settlement::Unknown`, or
  `PendingUntil` before its instant) keeps its reservation charged, keeps a
  runtime-wide permit (expired `PendingUntil` permits are released by the
  next admission or finish of any broker of the runtime) and prevents the
  run from being published.
- Cgroup directory removal checks inode identity and then removes by path;
  a rename between the check and `rmdir` is not excluded.
- Run files are addressed by canonical path, not through a held directory
  descriptor.
- In-program native validation is advisory: a program can always send any
  JSON it wants on its own behalf; the broker's parse, grammar and schema
  checks are authoritative.

## Tests

```bash
XDG_RUNTIME_DIR=/run/user/$(id -u) BLITZ_SANDBOX_TESTS=1 \
  nix develop -c cargo test -p blitz-sandbox -- --test-threads=1
```

Broker protocol tests always run; end-to-end tests (all callback vectors,
isolation of trusted bindings, forged envelopes, schema and budget
enforcement, deadlines) run only with `BLITZ_SANDBOX_TESTS=1`.

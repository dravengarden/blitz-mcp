# blitz-sandbox

Program sandbox for the lean read profile (P1, development mode only).

## Architecture

- **Supervisor** (`blitz-supervisor`): started through `systemd-run --user
  --scope -p Delegate=yes --slice=blitz.slice` in a fresh delegated cgroup v2
  subtree outside the caller's cgroup. At start it requires exclusive
  ownership of that subtree and obtains positive evidence that `cgroup.kill`
  alone empties a populated group. A launcher whose exit cannot be confirmed
  is retained and makes the supervisor refuse further runs. It is the only launcher of program
  processes: per run it creates a cgroup with memory (no swap), pids and CPU
  limits and fixes a monotonic deadline; a launcher moves itself into the run
  cgroup and waits on a barrier that the supervisor releases only after
  observing it there. Input, output and exit are handled concurrently against
  the deadline; the group is killed and verified empty before the single
  verdict, and `completed` requires the deadline not to have passed at that
  moment. A group that cannot be emptied makes the supervisor refuse further
  runs. Control frames are size-bounded.
- **Runtime**: one absolute deadline covers the source check or TS stripping
  (esbuild, for JS too) and execution (`workerd test`), and the runtime
  re-checks it before releasing anything. Both stages run inside bubblewrap
  with every namespace unshared, capabilities dropped, and only the tools'
  `nix-store -qR` closures, the run files and the broker socket mounted
  read-only; without a closure the runtime refuses to start. Supervisor
  replies are size-bounded and awaited with a deadline. Run directories are created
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
  read operations only, input schema and grammar, exact per-call row/byte
  reservations (refused when unusable), deadlines from ingress, late results
  suppressed, output depth/size/grammar/schema checks, usage settled once
  (overruns debited conservatively), `Done`/`PendingUntil`/`Unknown` failure
  settlement, admission closed before final accounting. Handler error codes
  outside a fixed list become `backend_error`.

## Self-checks and mode

Start-up checks: cgroup delegation and kill probe (a process blocked on a
supervisor-owned pipe must die by SIGKILL through `cgroup.kill` alone),
closure-limited mounts (required), and egress. Confirmed reachability or a failed
probe refuses start-up in every mode; only a missing positive control (no
non-loopback address) is tolerated, and only in `Mode::Dev`. Egress is denied when a listener on the host's non-loopback address
must be reachable from the host (positive control) yet unreachable from the
sandbox, a loopback listener must be unreachable too, and neither may see a
connection. **seccomp is not
implemented**, so `Mode::Production` refuses to start; only the explicitly
unsafe `Mode::Dev` runs.

## Not yet guaranteed (provisional)

- Gates for delayed launch, delayed timer, caller loss, supervisor loss and
  overlapping supervisor generations are not yet automated tests. The run
  deadline is one absolute CLOCK_MONOTONIC instant shared by runtime and
  supervisor and re-checked at barrier release and before result release.
- After supervisor loss, a running run relies on bubblewrap's
  parent-death signal and the launcher's barrier EOF; there is no independent
  owner that records the verdict or cleans up afterwards.
- Handlers materialize a result before the broker checks its size; adapters
  must honor `CallContext` limits.
- The launch barrier shares the launcher's stdin (one `go` line, then the
  payload); the trusted launcher reads it byte by byte from the raw file
  descriptor and re-checks the absolute deadline immediately before `exec`.
- Handler work without completion evidence (`Settlement::Unknown`, or
  `PendingUntil` before its instant) keeps its reservation charged, keeps a
  runtime-wide permit and prevents the run from being published.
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

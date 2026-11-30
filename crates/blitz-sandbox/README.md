# blitz-sandbox

Program sandbox for the lean read profile (P1, development mode only).

## Architecture

- **Supervisor** (`blitz-supervisor`): started through `systemd-run --user
  --scope -p Delegate=yes --slice=blitz.slice` in a fresh delegated cgroup v2
  subtree outside the caller's cgroup. At start it requires exclusive
  ownership of that subtree and probes limit installation, `cgroup.kill` and
  emptiness checks with a real process. It is the only launcher of program
  processes: per run it creates a cgroup with memory (no swap), pids and CPU
  limits and fixes a monotonic deadline; a launcher moves itself into the run
  cgroup and waits on a barrier that the supervisor releases only after
  observing it there. Input, output and exit are handled concurrently against
  the deadline; the group is killed and verified empty before the single
  verdict, and `completed` requires the deadline not to have passed at that
  moment. A group that cannot be emptied makes the supervisor refuse further
  runs. Control frames are size-bounded.
- **Runtime**: one absolute deadline covers TS stripping (esbuild) and
  execution (`workerd test`), both inside bubblewrap with every namespace
  unshared, capabilities dropped, only the tools' store closures, the run
  files and the broker socket mounted read-only. Run directories are created
  exclusively with mode 0700 under a private root; files are 0600 and created
  with `create_new`.
- **Three workerd isolates**: `program` (untrusted; only a `GATEWAY`
  binding), `gateway` (trusted; broker binding and both direction secrets,
  re-parses requests as plain data, assigns call ids, signs requests and
  verifies signed replies) and `runner` (trusted; calls the program once and
  prints the single nonce-tagged terminal envelope). Global outbound is a
  network service with no allowed destinations.
- **Broker**: bounded headers and body, I/O timeouts, per-connection
  handling, constant-time HMAC, one strict parse, read operations only,
  input and output schema validation, call-id reuse refusal, per-call
  row/byte reservations within the run budget, handler deadlines, and
  reservations held when a handler cannot prove its backend work settled.
  Handler error codes outside a fixed list become `backend_error`.

## Self-checks and mode

Start-up checks: cgroup delegation and kill probe, egress denial (a reachable
host-local listener and an Internet destination must both be unreachable and
the listener must see nothing), and closure-limited mounts. **seccomp is not
implemented**, so `Mode::Production` refuses to start; only the explicitly
unsafe `Mode::Dev` runs.

## Not yet guaranteed (provisional)

- Gates for delayed launch, delayed timer, caller loss, supervisor loss and
  overlapping supervisor generations are not yet automated tests.
- After supervisor loss, a running run relies on bubblewrap's
  parent-death signal and the launcher's barrier EOF; there is no independent
  owner that records the verdict or cleans up afterwards.
- Handlers materialize a result before the broker checks its size; adapters
  must honor `CallContext` limits.

## Tests

```bash
XDG_RUNTIME_DIR=/run/user/$(id -u) BLITZ_SANDBOX_TESTS=1 \
  nix develop -c cargo test -p blitz-sandbox -- --test-threads=1
```

Broker protocol tests always run; end-to-end tests (all callback vectors,
isolation of trusted bindings, forged envelopes, schema and budget
enforcement, deadlines) run only with `BLITZ_SANDBOX_TESTS=1`.

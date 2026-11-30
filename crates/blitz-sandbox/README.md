# blitz-sandbox

Program sandbox for the lean read profile (P1, in progress).

- **Supervisor** (`blitz-supervisor`): started by the runtime through
  `systemd-run --user --scope -p Delegate=yes --slice=blitz.slice`, so it runs
  in its own delegated cgroup v2 subtree outside the caller's cgroup and keeps
  enforcing deadlines if the caller dies. It is the only component that
  launches program processes: it creates a per-run cgroup with memory (no
  swap), pids and CPU limits, fixes a monotonic deadline before launch,
  closes and kills the group, verifies it empty, and records one verdict.
  `completed` is recorded only before the deadline.
- **Runtime**: TS is stripped by esbuild and the program runs in `workerd
  test` mode, both inside bubblewrap (all namespaces unshared, no network,
  capabilities dropped, read-only `/nix/store` and run files). workerd's
  global outbound is a network service with no allowed destinations; the only
  binding is the broker. Results are tagged with a per-run nonce the program
  cannot read.
- **Shim**: validates every value passed to a broker binding as a native JS
  value before serialization (`spec/vectors/callbacks/v1.json`) and
  authenticates calls with a per-run HMAC secret.
- **Broker**: HTTP/1.1 over a private Unix socket; verifies the HMAC, parses
  with the core's strict ingress, refuses call-id reuse and debits the run
  budget before calling the integrator's `Handler`.
- **Self-checks**: cgroup delegation and egress denial are probed at start.
  seccomp filtering is **not implemented yet**, so `Mode::Production` refuses
  to start; only the explicitly unsafe `Mode::Dev` runs.

End-to-end tests need workerd, bubblewrap, esbuild (all in `nix develop`) and
a user systemd instance with cgroup delegation:

```bash
XDG_RUNTIME_DIR=/run/user/$(id -u) BLITZ_SANDBOX_TESTS=1 \
  nix develop -c cargo test -p blitz-sandbox -- --test-threads=1
```

CI runs the crate's unit tests; the end-to-end tests skip there.

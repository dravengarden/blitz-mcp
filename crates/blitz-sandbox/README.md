# blitz-sandbox

Hardened CodeAct program sandbox for Blitz MCP:

- **`blitz-supervisor`**: standalone supervisor binary managing a delegated cgroup v2 subtree, memory/PID limits, monotonic wall-clock deadlines, cooperative early cancellation, and fenced cgroup reaping (`cgroup.kill`).
- **`runtime`**: 3-isolate `workerd` (`runner` -> `program` -> `gateway`) + `esbuild` TS compilation inside `bubblewrap` with closure-limited read-only mounts, denied egress, and a verified seccomp-BPF denylist (`Mode::Production` fails closed if any probe fails).
- **`broker`**: HMAC-authenticated Unix-socket broker enforcing strict raw ingress, grant scope intersection, call/byte budgets, and `WriteSession` taint-on-caught-refusal rollback for staged atomic write programs.
- **`pool`**: `RuntimePool` with FIFO concurrency admission and queue-wait deadline deduction.

## Running Production Sandbox Tests

```bash
XDG_RUNTIME_DIR=/run/user/$(id -u) BLITZ_SANDBOX_TESTS=1 \
  nix develop -c cargo test -p blitz-sandbox -- --test-threads=1
```

Part of [Blitz MCP](https://github.com/dravengarden/blitz-mcp).

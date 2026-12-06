# Operations and data reports (Rust)

A standalone Rust 2024 Cargo package composing the `blitz-mcp` facade,
rmcp and Tower. The only destructive operation removes an authored staging
snapshot from an in-memory set. The report rows are synthetic; the server
does not access a filesystem or operations system through a tool.

## Run locally

From the repository root:

```sh
nix develop --no-update-lock-file -c bash -eu -o pipefail -c '
  cd examples/rust-ops-mrtr-tasks
  cargo build --locked
  cargo fmt --all -- --check
  cargo clippy --locked --all-targets -- -D warnings
  cargo run --locked -- 8080 ops.sqlite
'
```

Arguments are `[port] [database path]`. The default port is 8080 and the
default database is `ops.sqlite`; use port 0 to get an ephemeral endpoint
printed on stdout. HTTP uses the stable, stateless rmcp service with a
64 KiB request budget and no legacy fallback. The Registry template and
Server Card are available at `/server.json` and `/mcp/server-card`.

Execute the independent HTTP client smoke test:

```sh
nix develop --no-update-lock-file -c examples/rust-ops-mrtr-tasks/smoke.sh
```

It launches the real binary, verifies all the flows below, then restarts it
against the same temporary SQLite database.

## Client flow

- Discover Skills, read the `ops-review` manifest and verify the bytes of
  `SKILL.md` and the report-scope reference using `client::Client`.
- `snapshot_status` returns two synthetic staging IDs.
- `export_report` returns 128 synthetic rows. The Tower
  `OverflowLayer` measures the complete result against a 512-byte inline
  threshold. It retains full JSON in a shared bounded `MemoryOverflowStore`
  (64 entries, 1 MiB, private 60-second TTL). The caller receives compact
  structured metadata and a standard `resource_link`, then optionally
  calls `read_link` over MCP to fetch the full result. No report JSON is
  inserted into the small model result.
- `purge_snapshot` with `{"snapshotId":"draft-001"}` requires a client
  supporting Form Mode elicitation. The first call returns
  `input_required` with an exact confirmation question and an authenticated
  `requestState`. On an explicitly accepted response, send the original
  arguments, state, and `inputResponses` for the `confirm` form. The handler
  verifies the token's time/principal/method/name, binds the exact arguments
  and pending schema, then removes only that ID. Decline, cancel, false
  approval, invalid tokens, and changed arguments cannot remove it. An
  accepted retry for the same ID is a no-op once absent. No automatic host
  approval is installed; the smoke client supplies deterministic answers
  only for this sample form. Tokens are signed rather than encrypted,
  using a fresh process-local random key.
- `start_report` requires negotiated `io.modelcontextprotocol/tasks` and
  Form Mode. It persists the task before returning `resultType: "task"`.
  Poll `tasks/get`; while input is required, answer the `scope` form with
  `summary` or `exceptions` using `tasks/update`. The worker produces an
  aggregate count. `tasks/cancel` is cooperative: the worker acknowledges
  cancellation, and terminal states cannot be changed.

SQLite operations run on blocking workers, limited report jobs have eight
concurrent slots, and the worker waits at most approximately 15 seconds for
input. Task records have a ten-minute TTL. The smoke test proves a completed
record survives process restart. This is durable **task state**, not a job
queue: the sample does not resume unfinished work after a crash. A hosted
system must add persistent job scheduling, cleanup for expired database
records, and its own retry policy.

## SEP-414 and deployment

The client sets a validated W3C `traceparent` / `tracestate` carrier with
`TraceContext`. The `TelemetryLayer` receives the remote parent and emits
bounded MCP/GenAI dimensions. The sample sink only increments an aggregate
remote-parent count, available via `mem://ops/trace-count`; the smoke test
checks the increment. It does not record trace IDs, baggage, tool inputs, or
resource bodies.

This server's single trusted sample principal is scoped to a loopback
workspace. Do not expose it on untrusted networks. For a real service,
supply authenticated principals, a securely managed shared continuation
key, independently enforced idempotence/authorization, durable execution
policy, and a distributed overflow store if multiple replicas need the links.

# blitz-server

The lean read profile as an MCP server on the official Rust SDK
([rmcp](https://crates.io/crates/rmcp) 3.12).

- Exposes exactly `status` and `read`, with definitions taken verbatim from
  `spec/tools/` (fixed order; resident surface well under 4 KiB).
- `read({help})` returns the manifest's revisioned help (`index` or one
  topic); `read({program})` runs one TS/JS program in the sandbox runtime
  against the integrator's read `Handler`.
- Every run is bound to the server's authenticated session `Grant`
  (`session`, `revision`, `scopes`): the integrator's `Handler::authorize`
  receives it with each call's deadline, and the broker intersects every
  decision with the grant's scopes (an empty grant admits nothing).
- Errors are structured tool errors (`isError`) with the stable code,
  retryability and fixed catalog hint from `spec/errors.json`, plus a
  schema-derived field path when available.
- Both protocol eras are served: `2025-11-25` (`initialize`) and
  `2026-07-28` (stateless, `server/discover`).
- `execute` is not exposed yet (v1 actions need gated action adapters).

```rust
let server = BlitzServer::new(manifest, runtime, handler, RunLimits::default(), grant);
server.serve(rmcp::transport::stdio()).await?.waiting().await?;
```

# blitz-server

Full-surface Blitz MCP server supporting both [`rmcp`](https://crates.io/crates/rmcp) 3.12 (`BlitzServer`) and transport-agnostic JSON-RPC dispatch (`jsonrpc::handle_jsonrpc`, available with `default-features = false`).

- **Tools**: `status`, `read` (`help` or TS/JS program), `execute` (single-action idempotent `ActionExecutor` and/or composed staged atomic `WriteSessionFactory`), `receipt` (`ReceiptResolver`), plus optional `DirectTool` shortcuts.
- **Resources**: optional `sdk_resource_uri` serving `blitz_manifest::sdk_document(&manifest)` via `resources/list` and `resources/read`.
- **Customization**: `SurfaceConfig` (`tool_prefix`, `expose_status`, `expose_direct_tools`, `accept_code_alias`, `instructions`, `max_timeout_ms`) and `StatusExtender`.
- **Dual-Era MCP**: serves stateless `2026-07-28` (`server/discover`) and stateful `2025-11-25`..`2024-11-05` (`initialize`) simultaneously.
- **Concurrency**: supports both single `Runtime` and concurrent `RuntimePool` via `RuntimeBackend`.

Part of [Blitz MCP](https://github.com/dravengarden/blitz-mcp).

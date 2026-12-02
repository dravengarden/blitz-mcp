# Quickstart Guide

This guide walks through building a complete Blitz MCP server in Rust with read composition, idempotent writes, staged atomic transactions, durable receipts, and both `rmcp` stdio and transport-agnostic JSON-RPC dispatch.

## 1. Prerequisites

### Runtime binaries (`blitz-runtime`)

`blitz-sandbox` requires four host executables on Linux:

- `workerd` (V8 isolate host)
- `esbuild` (TypeScript stripping inside the sandbox)
- `bwrap` (`bubblewrap` namespace isolation)
- `blitz-supervisor` (delegated cgroup v2 + deadline watchdog binary built from `blitz-sandbox`)

With Nix, all four are bundled and pinned automatically:

```bash
nix build github:dravengarden/blitz-mcp#blitz-runtime
# or enter the dev shell:
nix develop
```

Or configure explicit paths via `Tools`:

```rust
use blitz_mcp::sandbox::runtime::Tools;

let tools = Tools {
    workerd: "/path/to/workerd".into(),
    esbuild: "/path/to/esbuild".into(),
    bwrap: "/path/to/bwrap".into(),
    supervisor: "/path/to/blitz-supervisor".into(),
};
```

## 2. Author a Canonical Manifest

Define your read and write operations in `manifest.json` conforming to [`spec/manifest.schema.json`](../../spec/manifest.schema.json):

```json
{
  "schema": "blitz.manifest/v1",
  "service": { "name": "orders", "version": "1.0.0" },
  "budgets": {
    "max_calls": 16,
    "max_output_bytes": 32768,
    "default_timeout_ms": 5000
  },
  "operations": [
    {
      "name": "orders.list",
      "kind": "read",
      "topic": "orders",
      "summary": "List recent orders for the active tenant.",
      "input": {
        "type": "object",
        "properties": {
          "limit": { "type": "integer", "minimum": 1, "maximum": 50, "x-blitz-grammar": "int53" }
        },
        "additionalProperties": false
      },
      "output": { "type": "object" }
    },
    {
      "name": "orders.cancel",
      "kind": "write",
      "topic": "orders",
      "summary": "Cancel an open order by ID.",
      "action": {
        "domain": "orders",
        "staged": true,
        "requires_confirmation": false,
        "long_running": false,
        "external_effects": false
      },
      "input": {
        "type": "object",
        "properties": {
          "id": { "type": "string", "x-blitz-grammar": "id_string" },
          "reason": { "type": "string" }
        },
        "required": ["id"],
        "additionalProperties": false
      },
      "output": { "type": "object" }
    }
  ]
}
```

Validate the manifest and generate `api.d.ts` + `help.json`:

```bash
cargo run --bin blitz-gen -- manifest.json --out generated/
```

`blitz-manifest` also produces runtime-generated TypeScript declarations (`declarations(&m)`, `write_declarations(&m)`) and a combined `sdk_document(&m)` for MCP `resources/read`.

## 3. Implement Read & Write Traits

1. **`Handler`** (`blitz_sandbox::broker::Handler`): authorizes and executes read operations during `read({ program })` runs.
2. **`ActionExecutor`** (`blitz_server::ActionExecutor`, optional): executes single-action idempotent `execute({ action, arguments, operation })` calls.
3. **`WriteSessionFactory`** + **`WriteSession`** (optional): opens a staged transaction for composed write programs `execute({ program, operation })`, buffers mutations, commits atomically on clean completion, and rolls back on error or tainted refusal.
4. **`ReceiptResolver`** (optional): resolves `receipt({ operation, domain })` lookups from your durable receipt store (`MemoryReceiptStore` is provided for tests and in-memory use).

## 4. Assemble and Serve `BlitzService`

```rust
use std::sync::Arc;
use blitz_mcp::manifest;
use blitz_mcp::sandbox::pool::{PoolConfig, RuntimePool};
use blitz_mcp::sandbox::runtime::{Mode, RunLimits, Tools};
use blitz_mcp::server::{BlitzServer, BlitzService, RuntimeBackend, SurfaceConfig};

async fn serve(
    handler: Arc<dyn blitz_mcp::sandbox::broker::Handler>,
    grants: Arc<dyn blitz_mcp::server::GrantProvider>,
    actions: Arc<dyn blitz_mcp::server::ActionExecutor>,
    writes: Arc<dyn blitz_mcp::server::WriteSessionFactory>,
    receipts: Arc<dyn blitz_mcp::server::ReceiptResolver>,
) -> Result<(), Box<dyn std::error::Error>> {
let manifest = Arc::new(manifest::parse(include_bytes!("../../examples/commerce/manifest.json"))?);
let pool = Arc::new(RuntimePool::start(
    Tools::from_env()?,
    "/run/user/1000/orders-blitz".into(),
    Mode::Production,
    PoolConfig { max_concurrent: 4, ..PoolConfig::default() },
)?);

let service = BlitzService::builder_with_backend(
    manifest,
    RuntimeBackend::Pool(pool),
    handler,
    RunLimits::default(),
    grants,
)
.with_action_executor(actions)
.with_write_sessions(writes)
.with_receipt_store(receipts)
.with_receipt_authorizer(receipt_authorizer)
.with_surface(SurfaceConfig {
    sdk_resource_uri: Some("orders://sdk/v1".into()),
    expose_status: true,
    accept_code_alias: true,
    max_timeout_ms: 30_000,
    ..SurfaceConfig::default()
})
.build();

// Option A: Standard MCP stdio via rmcp with strict raw-byte ingress
let server = BlitzServer::from_service(service);
server.serve_strict_stdio().await?.waiting().await?;
    Ok(())
}
```

### Option B: Custom HTTP / Custom Transport (No `rmcp` Dependency)

Enable `default-features = false` on `blitz-server` and call `blitz_server::jsonrpc::handle_jsonrpc_bytes` directly from your HTTP handler (Axum, Hyper, raw TCP, etc.):

```rust
use blitz_server::jsonrpc::handle_jsonrpc_bytes;

let reply = handle_jsonrpc_bytes(&service, &grant, raw_request_bytes, protocol_header, cancel_flag.as_ref());
// reply.status (200 / 202 / 400) and reply.body (Option<serde_json::Value>)
```

## 5. Run the Built-in Commerce Demo

```bash
# Inspect generated declarations and help:
cargo run --bin blitz-gen -- examples/commerce/manifest.json --out examples/commerce --check

# Run the tenant-scoped SQLite demo server over stdio:
nix develop -c cargo run --bin blitz-commerce-demo
```

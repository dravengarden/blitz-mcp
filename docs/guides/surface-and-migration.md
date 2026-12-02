# Surface Customization & Migration Guide

Blitz MCP's `SurfaceConfig` lets you expose either the canonical lean 4-tool surface (`status`, `read`, `execute`, `receipt`) or a customized surface with tool prefixes, direct shortcut tools, and SDK resources for drop-in migration of existing MCP servers.

## `SurfaceConfig` Reference

```rust
use blitz_server::SurfaceConfig;

let surface = SurfaceConfig {
    // Optional prefix applied to built-in tools (e.g. Some("memory_".into())
    // yields memory_status, memory_read, memory_execute, memory_receipt).
    tool_prefix: None,

    // Optional MCP resource URI serving `blitz_manifest::sdk_document(&manifest)`.
    sdk_resource_uri: Some("myapp://sdk/v1".into()),

    // Optional server instructions returned in initialize / server/discover.
    instructions: Some("Use status for scopes, read({help:'index'}) for APIs.".into()),

    // Whether to expose the `status` tool (default: true).
    expose_status: true,

    // Whether to also expose `manifest.direct_tools` as top-level MCP tools.
    expose_direct_tools: false,

    // Accept `{ code }` as an alias for `{ program }` in read/execute calls.
    accept_code_alias: true,

    // Upper bound for caller-supplied `timeout_ms`.
    max_timeout_ms: 60_000,
};
```

## Discovering TypeScript Signatures

`read({ help: "index" })` returns the manifest revision and a compact topic
directory. Call `read({ help: "<topic>" })` for that topic's TypeScript
declarations with JSDoc, plus its action contracts. If an index entry has a
`help` field, use it as the selector. For example, a topic named `index`
uses a qualified selector such as `index.search`. Reuse the same help until
the manifest revision changes. `read({ help: "sdk" })` returns the full SDK.

Servers can opt in with `.with_help_hints(true)` on `BlitzService::builder`.
This appends at most 512 UTF-8 bytes of generated guidance to MCP handshake
instructions, including pointers from eligible direct shortcuts to their read
help. Enable it when the client exposes the read tool to the model, and keep
custom instructions focused on application-specific guidance.

On the `next` branch, build with the `preview` feature and set
`.with_exact_help(true)`. For example, `read({ help: "orders.get" })`
returns that operation's signature and JSDoc, or its action contract with
argument and result types. Top-level topics and valid nested namespace
prefixes still return topic help. A reserved topic such as `index` uses the
selector listed in the index, such as `index.`. Unknown qualified names return
`invalid_help` with bounded suggestions from the same topic when available.

## Direct Shortcut Tools (`DirectTool`)

Some high-frequency operations (such as `memory_search` or `memory_get`) benefit from a direct single-call MCP tool alongside CodeAct composition. Declare them in `manifest.json` under `direct_tools` and set `expose_direct_tools: true`:

```json
"direct_tools": [
  {
    "name": "orders_get",
    "operation": "orders.get",
    "description": "Fetch a single order by ID without launching a program."
  }
]
```

Direct tools share the exact same `Handler`, `Grant`, strict ingress validation, and error catalog as CodeAct calls, while bypassing sandbox startup latency for trivial lookups.

## Extending `status` Output (`StatusExtender`)

Attach service-specific metadata (e.g. store sequence, active machines, feature flags) to `status` responses via `.with_status_extender(...)`:

```rust
let service = BlitzService::builder(...)
    .with_status_extender(Arc::new(|grant| {
        let mut extra = serde_json::Map::new();
        extra.insert("tenant".into(), serde_json::json!(grant.session));
        extra
    }))
    .build();
```

## Dual-Era MCP Protocol Support

`blitz-server` serves both MCP eras on the same endpoint:

| Era | Version(s) | Discovery | Transport |
|---|---|---|---|
| **Latest (Stateless)** | `2026-07-28` | `server/discover` + per-request `_meta["io.modelcontextprotocol/protocolVersion"]` and `Mcp-Method` / `Mcp-Name` headers | `rmcp` or `jsonrpc::handle_jsonrpc` |
| **Legacy (Stateful)** | `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05` | `initialize` handshake + `tools/list` / `resources/list` | `rmcp` or `jsonrpc::handle_jsonrpc` |

## Migrating an Existing MCP Server

1. **Generate or author `manifest.json`** covering all read and write operations, tagging numeric fields with `x-blitz-grammar` (`int53`, `decimal_string`, `id_string`).
2. **Mount `/mcp/blitz` alongside your existing `/mcp` endpoint** using `blitz_server::jsonrpc::handle_jsonrpc`.
3. **Wire your existing authorization & store layer** into `Handler`, `ActionExecutor`, `WriteSessionFactory`, and `ReceiptResolver`.
4. **Verify with real production probes** (`Mode::Production` + `tools/list`, `resources/read`, `status`, `read`, `receipt`, fail-closed `execute`).
5. **Cut over clients** (or expose prefixed tools + `DirectTool` shortcuts for zero-downtime drop-in replacement) and retire legacy Bun/Node/flat-tool layers once verified.

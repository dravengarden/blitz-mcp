# blitz-mcp v2 (Rust)

Composable Rust 2024 libraries for **stateless MCP 2026-07-28**, using the
official rmcp 3.12.1 SDK. There is no legacy lifecycle or mandatory
application tool surface.

| Facade module / feature | Independent crate | What it contributes |
| --- | --- | --- |
| protocol (always available) | blitz-protocol | Validated identifiers, strict profile validation, deterministic JSON, SDK adapter |
| skills | blitz-skills | Directory, embedded and dynamic providers, manifests, private views and file verification |
| resources | blitz-resources | Static and RFC 6570 template routing, bounds, overflow layer, TTL and subscriptions |
| discovery | blitz-discovery | Discover, Server Card, AI Catalog, Registry, tool catalog and HTTP mirrors |
| mrtr | blitz-mrtr | Form/URL input, stateless HMAC continuation tokens and response validation |
| tasks | blitz-tasks | Task lifecycle, memory and SQLite stores, cooperative cancellation |
| security | blitz-security | OAuth 2.1 resource-server policy and Bearer Tower layer, CIMD, DPoP binding hooks, token exchange, SHA-256 lockfile pinning, strict-schema/annotation/metadata auditors |
| observability | blitz-observability | W3C carriers, bounded telemetry and OpenTelemetry/Tower adapters |
| ui | blitz-ui | App HTML resources, restrictive resource CSP and compact model output |
| client | blitz-client | Composed SDK client |
| codeact (from 2.2.0) | blitz-codeact | One small tool for a large read API: typed SDK registry, compact help, Node.js runner and bubblewrap sandbox |
| experimental-2027-03-30 | blitz-protocol, blitz-client, blitz-security | Explicit draft opt-in; not advertised by stable entrypoints |

All stable modules except codeact are available with the default features. Select only
the modules needed, or depend directly on independent crates:

```toml
[dependencies]
blitz-mcp = { version = "=2.1.1", default-features = false, features = ["skills", "resources"] }
```

## CodeAct

The `codeact` feature gives agents a large read API through one tool. The model
fetches the declarations it needs and sends a program that calls your typed
functions. The crate documentation of `blitz-codeact` has an example. Programs
run in Node.js 24 or later, which the host must have installed.

`NodeRunner` alone is not a sandbox for hostile code. On Linux, add bubblewrap:

```rust,ignore
let runner = NodeRunner::new("/usr/bin/node")?.sandbox(
    BwrapSandbox::new("/usr/bin/bwrap")?.limits(CgroupLimits {
        parent: "/sys/fs/cgroup/system.slice/my-server.service".into(),
        memory_bytes: 256 * 1024 * 1024,
        max_processes: 64,
    })?,
);
```

The containment and the systemd settings for `limits` are the same as in the
[TypeScript package](../../packages/ts/README.md). Without `limits` a program can
exhaust the memory of the host. For programs from an adversary, implement
`Runner` over a virtual machine.

## Composition

- Implement an ordinary rmcp ServerHandler for your own application. Use
  the domain helpers inside its methods. Wrap the handler with
  protocol::Stable before constructing an HTTP transport; configure rmcp
  with legacy session mode disabled and stateless protocol metadata
  required. For byte transports, protocol::serve_stateless bypasses the
  handshake entirely.
- Construct Skills with skills::EmbeddedProvider, DirectoryProvider or
  DynamicProvider, register them in skills::Catalog and delegate Skills
  list/get/read/directory handlers. Supply a whole authenticated
  authorization context on each request. Directory providers are immutable
  snapshots; reload off the async executor when the collection changes.
  The directory provider follows no symlinks below the configured root.
- resources::ResourceRouter associates URIs with a configured root and
  byte bound. For dynamic RFC 6570 templates, provide a binding resolver
  and content reader. Full RFC 6570 expansions are not generally uniquely
  invertible; the router re-expands proposed bindings and checks exact URI
  equality before invoking the reader.
- Layer resources::OverflowLayer and observability::TelemetryLayer around
  a Tower service taking protocol::ToolCall and returning the SDK's
  CallToolResponse. Ensure resources/read can resolve the store's returned
  URI. Overflow applies only to complete results; input-required and task
  handles pass through.
- Protect the HTTP transport with security::BearerAuthLayer and a host
  security::TokenVerifier; publish security::metadata_response at
  security::metadata_path. Verified grants are placed in request
  extensions; denials carry RFC 6750/9728 WWW-Authenticate challenges,
  including step-up insufficient_scope. Clients pin tools/list, the Server
  Card and skill entries with security::Lockfile and refuse drift; CI can
  run security::audit_tools over a catalog.
- For MRTR, seal server-owned state with mrtr::ContinuationCodec and use
  the authenticated principal, original method/name and current time to
  open it. Signed tokens are visible to holders, not encrypted; do not
  put secrets in them. Bind the exact arguments and pending input schema
  in the signed application state when needed. The host owns
  reauthorization, key rotation and replay policy.
- For tasks, compose tasks::TaskRegistry with your TaskStore. Persist the
  seed before returning a handle; workers poll the private cancellation
  bit and acknowledge cancellation cooperatively. Use SQLite for
  restart-persistent records; the memory adapter survives RPC requests
  but not process restarts. Run blocking database I/O outside latency-
  sensitive async executor threads.
- Create explicit UI resources using ui::AppResource and link tools
  to them. HTML and CSP stay on the resource track; ui::model_summary
  validates the separate model result.
- Use client::Client::connect with a chosen rmcp transport and one
  authenticated context per connection. The Discover lifecycle never
  falls back; client calls validate profile shapes, cache only finite
  hinted results and verify static skill bytes against a held manifest.
  Elicitation callbacks and approval decisions are supplied by the host.

The bundled JSON Schemas are exact snapshots of the repository's shared
profile, tested against spec/ for drift. Validation is local and cannot
retrieve arbitrary schema references. Draft definitions are compiled and
accessible only behind the explicit experimental-2027-03-30 feature;
passing that feature does not enable any draft advertisement on the
stable handler or client.

## Live synthetic interoperability helper

Build in the pinned Nix shell:

```sh
cargo build -p blitz-mcp --example blitz-interop --locked
cargo run -p blitz-mcp --example blitz-interop --locked -- server 127.0.0.1:0
```

The HTTP server prints one readiness JSON line with endpoint and
protocolVersion, then serves strict stateless Streamable HTTP on loopback.
Use server --stdio for newline-delimited SDK JSON-RPC without startup output.

The helper supports the same method-oriented flags as the Go and TypeScript
interop executables:

```sh
cargo run -p blitz-mcp --example blitz-interop --locked -- -mode=server -transport=http -addr=127.0.0.1:8080
cargo run -p blitz-mcp --example blitz-interop --locked -- -mode=client -transport=http -endpoint=http://127.0.0.1:8080/mcp -method=tools/call -tool=echo -text=hello
cargo run -p blitz-mcp --example blitz-interop --locked -- -mode=client -transport=http -endpoint=http://127.0.0.1:8080/mcp -method=skills/get -uri=skill://demo/SKILL.md
```

The client prints one JSON result. Additional methods include server/discover,
tools/list, resources/list, resources/templates/list, resources/read,
skills/list, resources/directory/read and tasks/get/update/cancel. Supply
JSON RPC parameters with -params or a resource/skill URI or task ID with -uri.
The positional client URL command performs an aggregate smoke probe; use
client --stdio COMMAND [ARGS...] to probe an explicitly supplied fixture
executable.

The shared synthetic fixture offers echo, overflow, app, confirm and
start_task, along with mem://samples/notes.txt and skill://demo/SKILL.md.
Additional tools and binary/nested skill files exercise the Rust integration
tests, including cooperative worker completion/cancellation. The helper is
unauthenticated and must remain on loopback or local stdio. It uses a fixed
test-only key for MRTR and an in-memory task store. Draft capabilities use
the explicitly opted-in experimental library API; this helper serves the
released profile only.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo test -p blitz-mcp --no-default-features --locked
```

The workspace tests run all nine shared conformance suites (220 vectors),
including independent schema assertions and canonical fixture digest checks.
Live tests exercise actual rmcp client/server messages over duplex streams
and loopback HTTP with no model calls.

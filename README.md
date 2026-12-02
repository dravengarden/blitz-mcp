# Blitz MCP

**Ultra-token-efficient, production-hardened CodeAct toolkit for the [Model Context Protocol](https://modelcontextprotocol.io).**

Instead of flooding an agent's context window with dozens of flat JSON tool schemas and bouncing large intermediate payloads across model turns, Blitz MCP lets an agent send one small TypeScript/JavaScript program that composes multiple authorized operations inside a locked-down sandbox and returns only the compact JSON it selected.

Blitz MCP is **not** an MCP SDK fork. It layers on top of official MCP transports (`rmcp` 3.12+ or any custom HTTP/stdio JSON-RPC router) and ships one trusted Rust core with thin, vector-verified packages for **Rust, TypeScript, Python, and Go**.

```mermaid
flowchart LR
    Agent["Agent Client (MCP 2026-07-28 / 2025-11-25)"]
    Service["BlitzService (status / read / execute / receipt + DirectTools)"]
    Pool["RuntimePool (concurrent slots + cooperative cancel)"]
    Supervisor["blitz-supervisor (delegated cgroup v2 + deadline watchdog)"]
    Sandbox["bwrap + seccomp-BPF (no network, minimal closures)"]
    Workerd["3-Isolate workerd (runner -> program -> gateway)"]
    Broker["HMAC Unix Broker (strict ingress, grants, budgets, staged writes)"]
    Host["Your Backend (Handler / ActionExecutor / WriteSession / ReceiptStore)"]

    Agent <--> Service
    Service --> Pool
    Pool --> Supervisor
    Supervisor --> Sandbox
    Sandbox --> Workerd
    Workerd <--> Broker
    Broker <--> Host
```

## Why Blitz MCP?

| Capability | What Blitz MCP Provides |
|---|---|
| **Lean CodeAct Surface** | Compact resident surface (`status`, `read`, `execute`, `receipt`) under 4 KiB with revisioned, on-demand help (`read({ help: "index" \| topic })`) and an optional `sdk_document` MCP resource. |
| **Idempotent & Staged Atomic Writes** | Both single-action idempotent `execute({ action, arguments, operation })` and composed atomic multi-step programs (`WriteSession`) with taint-on-caught-refusal rollback, canonical `operation_fingerprint`, and durable `receipt` resolution. |
| **Flexible Drop-In Migration** | `SurfaceConfig` supports custom `tool_prefix`, `DirectTool` shortcut tools alongside CodeAct, `StatusExtender`, and `accept_code_alias`, so existing servers migrate cleanly without breaking clients. |
| **Defense-in-Depth Sandbox** | 3-isolate `workerd` (`runner` / `program` / `gateway`) + `esbuild` TS compilation inside pinned `bubblewrap` namespaces (egress denied) + seccomp-BPF denylist + `blitz-supervisor` over delegated cgroup v2 with an independent monotonic deadline watchdog and cooperative early cancellation. |
| **Dual-Era MCP** | Serves both stateless MCP `2026-07-28` (`server/discover`, `_meta` protocol headers) and stateful legacy eras (`2025-11-25` down to `2024-11-05`) simultaneously. |
| **Cross-Language Parity** | One trusted Rust execution core (`blitz-core`, `blitz-manifest`, `blitz-sandbox`, `blitz-server`) plus zero-dependency TypeScript (`npm`), Python (`PyPI`), and Go packages verified against shared `spec/vectors/`. |

---

## Packages

| Ecosystem | Package | Install | Role |
|---|---|---|---|
| **Rust** (`crates.io`) | `blitz-mcp` (`blitz-core`, `blitz-manifest`, `blitz-sandbox`, `blitz-server`) | `cargo add blitz-mcp` | Full embedded server, sandbox runtime, manifest codegen, and trusted core |
| **TypeScript** (`npm`) | `blitz-mcp` | `npm install blitz-mcp` | Strict ingress/JCS/digest, HMAC frame codec, write/receipt helpers, dual-era HTTP MCP client |
| **Python** (`PyPI`) | `blitz-mcp` | `pip install blitz-mcp` | Strict ingress/JCS/digest, HMAC frame codec, write/receipt helpers, dual-era HTTP MCP client |
| **Go** (`pkg.go.dev`) | `github.com/dravengarden/blitz-mcp/sdk/go` | `go get github.com/dravengarden/blitz-mcp/sdk/go` | Strict ingress/JCS/digest, HMAC frame codec, write/receipt helpers, dual-era HTTP MCP client |
| **Nix** (Runtime bundle) | `.#blitz-runtime` / `.#blitz-supervisor-static` | `nix build github:dravengarden/blitz-mcp#blitz-runtime` | Pinned `workerd` + `esbuild` + `bwrap` + static musl `blitz-supervisor` |

---

## Quickstart (Rust Server)

```rust
use std::sync::Arc;
use blitz_mcp::manifest;
use blitz_mcp::sandbox::broker::Grant;
use blitz_mcp::sandbox::runtime::{Mode, RunLimits, Runtime, Tools};
use blitz_mcp::server::{BlitzServer, BlitzService, SurfaceConfig};

# async fn run() -> Result<(), Box<dyn std::error::Error>> {
let manifest = Arc::new(manifest::parse(include_bytes!("../manifest.json"))?);
let runtime = Arc::new(Runtime::start(
    Tools::from_env()?,
    "/run/user/1000/my-blitz".into(),
    Mode::Production,
)?);

let service = BlitzService::builder(
    manifest,
    runtime,
    Arc::new(my_read_handler),
    RunLimits::default(),
    Arc::new(my_grant_provider),
)
.with_action_executor(Arc::new(my_action_executor))
.with_write_sessions(Arc::new(my_write_session_factory))
.with_receipt_resolver(Arc::new(my_receipt_resolver))
.with_surface(SurfaceConfig {
    sdk_resource_uri: Some("myapp://sdk/v1".into()),
    ..SurfaceConfig::default()
})
.build();

// Serve over rmcp stdio (or embed via blitz_server::jsonrpc::handle_jsonrpc in any HTTP server):
let server = BlitzServer::from_service(service);
server.serve(rmcp::transport::stdio()).await?.waiting().await?;
# Ok(())
# }
```

### Multi-Language Client & Core Examples

<details>
<summary><b>TypeScript (<code>npm install blitz-mcp</code>)</b></summary>

```ts
import { BlitzClient, ingest, digest, operationFingerprint } from "blitz-mcp";

const client = new BlitzClient({
  endpoint: "https://api.example.com/mcp/blitz",
  headers: { Authorization: `Bearer ${process.env.TOKEN}` },
});

const status = await client.status();
const result = await client.read(`
  const orders = await api.orders.list({ limit: 5 });
  return orders.items.map((o) => ({ id: o.id, total: o.total }));
`);
```
</details>

<details>
<summary><b>Python (<code>pip install blitz-mcp</code>)</b></summary>

```python
from blitz_mcp import BlitzClient

client = BlitzClient(
    endpoint="https://api.example.com/mcp/blitz",
    headers={"Authorization": "Bearer ..."},
)
status = client.status()
result = client.read("const items = await api.orders.list({ limit: 5 }); return items;")
```
</details>

<details>
<summary><b>Go (<code>go get github.com/dravengarden/blitz-mcp/sdk/go</code>)</b></summary>

```go
client := blitzclient.New("https://api.example.com/mcp/blitz",
    blitzclient.WithHeader("Authorization", "Bearer "+token),
)
status, err := client.Status(ctx)
res, err := client.Read(ctx, "return await api.orders.list({ limit: 5 });", "ts")
```
</details>

---

## Documentation

Start with [`docs/INDEX.md`](docs/INDEX.md) or jump directly to a guide:

- **[Quickstart Guide](docs/guides/quickstart.md)** — Manifest authoring, `blitz-gen` codegen, wiring `BlitzService` (stdio & HTTP), and running the commerce demo.
- **[Sandbox & Architecture Guide](docs/guides/architecture.md)** — 3-isolate `workerd` topology, `blitz-supervisor` delegated cgroup v2, seccomp-BPF denylist, pinned `bwrap` closures, HMAC Unix broker, and `RuntimePool`.
- **[Writes & Receipts Guide](docs/guides/writes-and-receipts.md)** — Idempotent single-action `execute`, composed staged atomic writes (`WriteSession`), taint-on-caught-refusal rollback, `OperationId`, and `receipt` reconciliation.
- **[Surface Customization & Migration Guide](docs/guides/surface-and-migration.md)** — `SurfaceConfig`, `DirectTool` shortcuts, `sdk_document` resources, dual-era MCP (`2026-07-28` + `2025-11-25`), and migrating flat-tool servers.
- **[Packaging & Release Guide](docs/guides/packaging-and-releases.md)** — Publishing to crates.io, npmjs, PyPI, Go modules, Nix flake bundles, and GitHub Releases.
- **[Profile Specification](docs/profile/v1.md)** · **[Spec & Test Vectors](spec/README.md)** · **[ADRs](docs/adr/README.md)** · **[Evals](docs/evals.md)** · **[Roadmap](docs/roadmap.md)**

---

## Repository Map

| Path | Contents |
|---|---|
| [`crates/blitz-mcp/`](crates/blitz-mcp/) | Top-level Rust facade crate re-exporting `core`, `manifest`, `sandbox`, and `server` |
| [`crates/blitz-core/`](crates/blitz-core/) | Trusted core: strict raw JSON ingress, JCS/SHA-256 digests, HMAC frame protocol, budgets, `writes` & `ReceiptStore` |
| [`crates/blitz-manifest/`](crates/blitz-manifest/) | Manifest validation, `api.d.ts` / `write_declarations` / `sdk_document` / `help.json` codegen, and `blitz-gen` CLI |
| [`crates/blitz-sandbox/`](crates/blitz-sandbox/) | `blitz-supervisor` binary, 3-isolate `workerd`+`esbuild`+`bwrap`+seccomp+cgroup runtime, `RuntimePool`, `WriteSession`, broker |
| [`crates/blitz-server/`](crates/blitz-server/) | `BlitzService`, `BlitzServer` (`rmcp` 3.12), transport-agnostic `jsonrpc::handle_jsonrpc`, `SurfaceConfig`, `DirectTool` |
| [`crates/blitz-commerce-demo/`](crates/blitz-commerce-demo/) | Runnable tenant-scoped SQLite demo server over the synthetic commerce fixture |
| [`packages/ts/`](packages/ts/) | TypeScript/Node.js npm package (`blitz-mcp`), verified against shared `spec/vectors/` |
| [`packages/python/`](packages/python/) | Python PyPI package (`blitz-mcp` / `blitz_mcp`), verified against shared `spec/vectors/` |
| [`sdk/go/`](sdk/go/) | Go module (`github.com/dravengarden/blitz-mcp/sdk/go`), verified against shared `spec/vectors/` |
| [`spec/`](spec/) | Machine-readable tool schemas, error catalog, protocol eras, and cross-language test vectors |
| [`examples/commerce/`](examples/commerce/) | Reference manifest with generated `api.d.ts` and `help.json` |
| [`eval/p0/`](eval/p0/) | Zero-token evaluation harness, fixtures, graders, statistics, and power simulation |
| [`tools/`](tools/) | Spec checker (`check_spec.py`), Python reference validator (`blitz_ref.py`), decision rule |

---

## Development & Verification

```bash
# Spec, schemas, and cross-language test vectors
python3 tools/check_spec.py
python3 -m unittest discover -s eval/p0

# Rust workspace (lints, unit tests, and full production sandbox E2E tests)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
BLITZ_SANDBOX_TESTS=1 nix develop -c cargo test --workspace --locked -- --test-threads=1

# Multi-language SDK suites (each verifies shared spec/vectors/)
node --test packages/ts/test/*.test.mjs
PYTHONPATH=packages/python/src python3 -m unittest discover -s packages/python/tests
(cd sdk/go && go test ./...)
```

## Name

Unrelated projects also use "blitz" with MCP (for example the `blitz-mcp` executable in `@codewithkenzo/blitz` and the `blitz-macos` app). This project publishes as **`blitz-mcp`** on GitHub, crates.io, npmjs, and PyPI, and `github.com/dravengarden/blitz-mcp/sdk/go` for Go.

## License

[Apache License 2.0](LICENSE).

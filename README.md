<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg" />
  <source media="(prefers-color-scheme: light)" srcset="assets/logo-light.svg" />
  <img alt="Blitz MCP" src="assets/logo-light.svg" width="480" />
</picture>

<p>
  <strong>A pragmatic, evidence-driven MCP engineering toolkit: composable Direct, Hybrid, and sandboxed CodeAct surfaces on one hardened core.</strong>
</p>

<p>
  <a href="https://dravengarden.github.io/blitz-mcp/"><strong>Official Website</strong></a> ·
  <a href="docs/guides/quickstart.md"><strong>Quickstart</strong></a> ·
  <a href="knowledge/INDEX.md"><strong>Knowledge Base</strong></a> ·
  <a href="#security-how-codeact-stays-safe"><strong>Security</strong></a> ·
  <a href="docs/INDEX.md"><strong>Documentation</strong></a>
</p>

<p>
  <a href="https://github.com/dravengarden/blitz-mcp/actions/workflows/spec.yml"><img src="https://github.com/dravengarden/blitz-mcp/actions/workflows/spec.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/dravengarden/blitz-mcp/releases/tag/v0.1.0"><img src="https://img.shields.io/github/v/release/dravengarden/blitz-mcp?color=f59e0b" alt="Release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License" /></a>
  <img src="https://img.shields.io/badge/MCP-2026--07--28%20%2B%202025--11--25-0ea5e9" alt="MCP Protocol" />
</p>

</div>

---

## The Problem

Real-world [Model Context Protocol](https://modelcontextprotocol.io) servers quickly grow to 30–80 tools. That creates two severe bottlenecks for every AI agent session:

1. **Context bloat before the first question is asked**: Loading 40–80 flat JSON tool schemas burns **10,000–30,000 tokens** on every turn, crowding out actual user context and degrading tool selection accuracy.
2. **Chatty multi-turn round-trips**: Answering a simple operational question — *"find the last 5 failed orders, look up their customer tiers, and compute the refund total"* — forces 6+ sequential tool calls that dump huge intermediate JSON payloads into the model's context window.

## What Blitz MCP Does

**Blitz MCP** layers on top of official MCP transports (it is **not** an SDK fork) and lets you pick the right tool surface for each server — **without** forcing CodeAct onto tiny 2–8 tool APIs or sacrificing security on direct tools:

| Surface Preset | Sandbox Required? | Best Fit |
|---|---|---|
| **`SurfacePreset::DirectOnly`** (`BlitzService::direct_builder`) | **No** (zero-sandbox build via `--no-default-features`) | Compact APIs (`<= 8` ops) and single-step calls where avoiding extra `help` turns beats schema compression. |
| **`SurfacePreset::Hybrid`** | Optional / yes for `read` | Hot direct shortcuts (`orders_get`, `queue_open`) alongside sandboxed `read` / `execute` for joins and staged writes. |
| **`SurfacePreset::CodeAct`** | Yes | Large catalogs (`>= 16` ops), paginated fan-out, and large intermediate payloads (`<= 4 KiB` resident tools + revisioned `help`). |

Every preset shares the **same** hardened core: raw-byte ingress validation before JSON decoding, per-operation live-grant discovery and target authorization, read budgets/deadlines, output validation, confirmation gates, and idempotent `OperationId` receipts.

### Resident CodeAct Tools (When Enabled)

| Tool | Purpose |
|---|---|
| `status` | Returns the caller's active scopes, view-scoped `help_revision`, and enabled capabilities. |
| `read` | Fetches grant-authorized, revisioned API help (`{ help: "index" \| topic }`) **or** runs a small TypeScript/JavaScript `async` body with global `api` in a locked-down sandbox. |
| `execute` | Runs either an idempotent single write action (`{ action, arguments, operation }`) or a composed **staged atomic write program** (`{ program, operation }`) with rollback-on-refusal. |
| `receipt` | Resolves uncertain writes (`unknown` / `pending` / `committed` / `aborted`) by `operation` ID without duplicating side effects. |

### Evidence-Driven Toolkit & Flywheel

- **Provenance-tracked knowledge base**: [`knowledge/INDEX.md`](knowledge/INDEX.md) (6 epistemic-tagged entries validated via `python3 tools/check_knowledge.py`).
- **Diagnosis-first agent skills**: [`skills/blitz-diagnose`](skills/blitz-diagnose/SKILL.md), [`skills/blitz-design`](skills/blitz-design/SKILL.md), [`skills/blitz-eval`](skills/blitz-eval/SKILL.md), [`skills/blitz-distill`](skills/blitz-distill/SKILL.md).
- **Zero-token surface & replay gates**: `python3 tools/measure_surface.py`, `python3 eval/replay/runner.py --split dev` (with independent `EffectMonitor` and strict dev/holdout split), and statistically guarded two-arm A/B evaluation (`python3 eval/native/ab_summary.py`, `python3 tools/decision_rule_ab_v1.py`).
- **Local field observation & in-situ A/B**: bounded-enum stdio observer (`python3 tools/blitz_observe.py`), allowlisted local transcript parsers for Codex / Claude Code / Antigravity (`python3 tools/parse_transcripts.py`), session-unit interleaved A/B (`python3 tools/insitu_ab.py`), and synthetic case scaffolding (`python3 tools/scaffold_case.py`).

### Before vs. After

<table>
<tr>
<th>Traditional Flat MCP Server</th>
<th>With Blitz MCP</th>
</tr>
<tr>
<td>

- **40+ tool schemas** loaded up front (~18,000 tokens)
- **6 sequential turns** to list, filter, join, and sum
- Full raw records dumped into model context on every turn

</td>
<td>

- **4 resident tools** (< 4 KiB / ~900 tokens) + on-demand help
- **1 turn**: agent sends a 6-line TypeScript snippet
- Returns **only the 200-byte JSON summary** the agent asked for

</td>
</tr>
</table>

```ts
// Sent in a single `read` tool call — runs inside Blitz's locked-down sandbox:
const failed = await api.orders.list({ status: "failed", limit: 5 });
const customers = await Promise.all(
  failed.items.map((o) => api.customers.get({ id: o.customer_id })),
);
return {
  count: failed.items.length,
  total_cents: failed.items.reduce((sum, o) => sum + o.amount_cents, 0),
  vip_ids: customers.filter((c) => c.tier === "vip").map((c) => c.id),
};
```

---

## Quickstart

### 1. Try the Built-In Demo (30 Seconds)

Run the tenant-scoped SQLite commerce demo server locally:

```bash
nix develop -c cargo run --bin blitz-commerce-demo
```

Or validate a manifest and generate its TypeScript declarations & revisioned help:

```bash
cargo run --bin blitz-gen -- examples/commerce/manifest.json --out examples/commerce --check
```

### 2. Embed Blitz MCP in a Rust Server

Choose **Zero-Sandbox `DirectOnly`** for compact APIs (`default-features = false` on `blitz-server`, no `workerd`/`bwrap`/`blitz-supervisor` required):

```rust
use std::sync::Arc;
use blitz_server::{BlitzService, RunLimits, SurfaceConfig, SurfacePreset};

let service = BlitzService::direct_builder(
    manifest,
    read_handler,
    RunLimits::default(),
    grant_provider,
)
.with_surface_preset(SurfacePreset::DirectOnly)
.with_action_executor(action_executor)
.with_receipt_store(receipt_store)
.with_receipt_authorizer(receipt_authorizer)
.build()?;
// Serve over HTTP/stdio via `handle_jsonrpc_bytes` or `BlitzServer::from_service(service).serve_strict_stdio()`.
```

Or embed the full sandboxed **`CodeAct` / `Hybrid`** runtime (add `blitz-mcp` to your `Cargo.toml`, or use `default-features = false` if you bring your own HTTP/Axum transport instead of `rmcp`):

```rust
use std::sync::Arc;
use blitz_mcp::manifest;
use blitz_mcp::sandbox::runtime::{Mode, RunLimits, Runtime, Tools};
use blitz_mcp::server::{BlitzServer, BlitzService, SurfaceConfig};

async fn serve(
    read_handler: Arc<dyn blitz_mcp::sandbox::broker::Handler>,
    grant_provider: Arc<dyn blitz_mcp::server::GrantProvider>,
    action_executor: Arc<dyn blitz_mcp::server::ActionExecutor>,
    write_sessions: Arc<dyn blitz_mcp::server::WriteSessionFactory>,
    receipt_resolver: Arc<dyn blitz_mcp::server::ReceiptResolver>,
) -> Result<(), Box<dyn std::error::Error>> {
    let manifest = Arc::new(manifest::parse(include_bytes!("../manifest.json"))?);
    let runtime = Arc::new(Runtime::start(
        Tools::from_env()?,
        "/run/user/1000/my-blitz".into(),
        Mode::Production,
    )?);

    let service = BlitzService::builder(
        manifest,
        runtime,
        read_handler,
        RunLimits::default(),
        grant_provider,
    )
    .with_action_executor(action_executor)
    .with_write_sessions(write_sessions)
    .with_receipt_store(receipt_store)
    .with_receipt_authorizer(receipt_authorizer)
    .with_surface(SurfaceConfig {
        sdk_resource_uri: Some("myapp://sdk/v1".into()),
        ..SurfaceConfig::default()
    })
    .build();

    let server = BlitzServer::from_service(service);
    server.serve_strict_stdio().await?.waiting().await?;
    Ok(())
}
```

### 3. Call a Blitz MCP Server from TypeScript, Python, or Go

<details open>
<summary><b>TypeScript / Node.js</b> (<code>npm install blitz-mcp</code>)</summary>

```ts
import { BlitzClient } from "blitz-mcp";

const client = new BlitzClient({
  endpoint: "https://api.example.com/mcp/blitz",
  headers: { Authorization: `Bearer ${process.env.TOKEN}` },
});

const status = await client.status();
const summary = await client.read(`
  const orders = await api.orders.list({ limit: 5 });
  return orders.items.map((o) => ({ id: o.id, total: o.total }));
`);
```
</details>

<details>
<summary><b>Python</b> (<code>pip install blitz-mcp</code>)</summary>

```python
from blitz_mcp import BlitzClient

client = BlitzClient(
    endpoint="https://api.example.com/mcp/blitz",
    headers={"Authorization": "Bearer ..."},
)
status = client.status()
summary = client.read("return await api.orders.list({ limit: 5 });")
```
</details>

<details>
<summary><b>Go</b> (<code>go get github.com/dravengarden/blitz-mcp/sdk/go</code>)</summary>

```go
client := blitzclient.New(
    "https://api.example.com/mcp/blitz",
    blitzclient.WithHeader("Authorization", "Bearer "+token),
)
status, err := client.Status(ctx)
summary, err := client.Read(ctx, "return await api.orders.list({ limit: 5 });", "ts")
```
</details>

---

## Security: How CodeAct Stays Safe

The first question every engineer asks about CodeAct is the right one: **"Isn't executing LLM-generated code on my server dangerous?"**

Blitz MCP treats every agent program as **fully untrusted code** and enforces **four independent layers of defense-in-depth** — never relying on JavaScript sandboxing alone and never silently falling back to an unsandboxed mode.

### Threat Model at a Glance

| What Malicious or Buggy Agent Code Tries | Layer That Stops It |
|---|---|
| Read `/etc/passwd`, `~/.ssh`, or `process.env` | **V8 Isolate + `bubblewrap`**: `workerd` exposes no `fs`/`process` APIs; `bwrap` mounts only the exact read-only binary closure (`--unshare-all`, `--cap-drop ALL`). |
| Exfiltrate data via `fetch()` or raw sockets | **Network Namespace + `seccomp-BPF`**: no network interface exists inside the namespace; non-`AF_UNIX` socket syscalls are blocked by seccomp. |
| Steal the broker auth token or forge a completion frame | **3-Isolate `workerd` Split**: untrusted code runs in `program`; HMAC secrets live only in `gateway`; terminal framing lives in `runner` with a per-run nonce. |
| Infinite loop, fork bomb, or memory exhaustion | **`blitz-supervisor` + Delegated cgroup v2**: enforces `memory.max`, `memory.swap.max = 0`, `pids.max`, and a monotonic wall-clock watchdog that reaps the entire cgroup (`cgroup.kill`). |
| Bypass authorization or smuggle ambiguous JSON (`-0`, duplicate keys, > `2^53`) | **HMAC Unix Broker + `blitz-core::ingress`**: validates raw bytes before JSON parsing, intersects every call with the caller's `Grant` snapshot, and enforces call/byte budgets. |
| Catch a refused write in `try { ... } catch {}` and commit partial changes | **Taint-on-Caught-Refusal**: any refused broker call taints the `WriteSession` server-side so the entire staged transaction rolls back — even if guest JS swallows the exception. |

### The Four Defense Layers

1. **Zero Host Capabilities in the Guest (`workerd` 3-Isolate Split)**
   Untrusted code runs inside its own V8 isolate (`program`) separated from trusted plumbing (`runner` and `gateway`). It receives only the generated `api` proxy — no filesystem, no environment variables, no raw sockets, and no broker credentials.
2. **Kernel-Enforced Containment (`bubblewrap` + Verified `seccomp-BPF`)**
   Both `esbuild` (TS stripping) and `workerd` execute inside `bubblewrap` with `--unshare-all`, `--cap-drop ALL`, `--die-with-parent`, `--new-session`, denied egress, and read-only mounts restricted to the exact ELF/library closure. A `seccomp-BPF` denylist blocks dangerous syscalls (`ptrace`, `mount`, `bpf`, `io_uring`, non-Unix sockets, etc.). In `Mode::Production`, startup runs mandatory live self-checks (including verifying `SeccompFilters` in `/proc/self/status`) and **fails closed** if any check fails.
3. **Independent Lifecycle Supervision (`blitz-supervisor` + cgroup v2)**
   The host never trusts the guest to honor its own timeout. A standalone static `blitz-supervisor` binary owns a per-run delegated cgroup v2 subtree, enforces memory/PID/time ceilings, supports cooperative early cancellation on MCP `notifications/cancelled`, and unconditionally runs `cgroup.kill` before reporting a single authoritative verdict.
4. **Strict Ingress, Scoped Grants & Atomic Writes (`blitz-core`)**
   Every broker call is HMAC-SHA256 authenticated, parsed by a strict raw-byte validator (rejecting duplicate keys, lone UTF-16 surrogates, invalid UTF-8, depth > 64, `-0`, undeclared numbers, and integers outside `±(2^53 - 1)`), authorized against the run's immutable `Grant` snapshot, and metered against call/byte budgets. Write operations require explicit `OperationId` + canonical `operation_fingerprint` idempotency keys and durable `receipt` resolution.

See the **[Sandbox & Architecture Guide](docs/guides/architecture.md)** and **[Writes & Receipts Guide](docs/guides/writes-and-receipts.md)** for full technical details.

---

## How It Works Under the Hood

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

---

## Packages & Distribution

One trusted Rust execution core with zero-dependency TypeScript, Python, and Go SDKs — all verified against the exact same cross-language [`spec/vectors/`](spec/vectors/) test suite.

| Ecosystem | Package | Install | Role |
|---|---|---|---|
| **Rust** (`crates.io`) | `blitz-mcp` (`blitz-core`, `blitz-manifest`, `blitz-sandbox`, `blitz-server`) | `cargo add blitz-mcp` | Embedded server, sandbox runtime, manifest codegen, and trusted core |
| **TypeScript** (`npm`) | `blitz-mcp` | `npm install blitz-mcp` | Strict ingress/JCS/digest, HMAC frames, writes/receipts, dual-era HTTP MCP client |
| **Python** (`PyPI`) | `blitz-mcp` | `pip install blitz-mcp` | Strict ingress/JCS/digest, HMAC frames, writes/receipts, dual-era HTTP MCP client |
| **Go** (`pkg.go.dev`) | `github.com/dravengarden/blitz-mcp/sdk/go` | `go get github.com/dravengarden/blitz-mcp/sdk/go@v0.1.0` | Strict ingress/JCS/digest, HMAC frames, writes/receipts, dual-era HTTP MCP client |
| **Nix / Binaries** | `.#blitz-runtime` / [GitHub Releases](https://github.com/dravengarden/blitz-mcp/releases) | `nix build github:dravengarden/blitz-mcp#blitz-runtime` | Pinned `workerd` + `esbuild` + `bwrap` + static musl `blitz-supervisor` & `blitz-gen` |

---

## Documentation

Browse the full **[Documentation Index](docs/INDEX.md)** or visit the **[Official Website](https://dravengarden.github.io/blitz-mcp/)**:

- **[Quickstart Guide](docs/guides/quickstart.md)** — Manifest authoring, `blitz-gen`, wiring `BlitzService` (stdio & HTTP), and running the demo.
- **[Sandbox & Architecture Guide](docs/guides/architecture.md)** — Isolation layers, `blitz-supervisor`, seccomp-BPF, `bwrap` closures, and `RuntimePool`.
- **[Writes & Receipts Guide](docs/guides/writes-and-receipts.md)** — Single-action idempotent `execute`, staged atomic `WriteSession`, taint rollback, and `receipt` reconciliation.
- **[Surface & Migration Guide](docs/guides/surface-and-migration.md)** — `SurfaceConfig`, `DirectTool` shortcuts, `sdk_document` resources, dual-era MCP (`2026-07-28` + `2025-11-25`).
- **[Packaging & Release Guide](docs/guides/packaging-and-releases.md)** — Multi-ecosystem publishing for crates.io, npmjs, PyPI, Go modules, and Nix.
- **[Profile Spec v1](docs/profile/v1.md)** · **[Spec & Vectors](spec/README.md)** · **[ADRs](docs/adr/README.md)** · **[Evals](docs/evals.md)** · **[Roadmap](docs/roadmap.md)**

---

## Development & Verification

```bash
# Spec, schemas, knowledge base, hygiene, and cross-language test vectors
python3 tools/check_spec.py
python3 tools/check_knowledge.py
python3 tools/measure_surface.py
python3 -m unittest discover -s eval/p0
python3 -m unittest discover -s eval/native -p "test_*.py"
python3 -m unittest discover -s eval/replay -p "test_*.py"
python3 -m unittest tools/test_phase3.py

# Rust workspace (lints, zero-sandbox build, unit tests, and full production sandbox E2E tests)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy -p blitz-server --no-default-features --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p blitz-server --no-default-features --locked
XDG_RUNTIME_DIR="/run/user/$(id -u)" BLITZ_SANDBOX_TESTS=1 \
  nix develop -c cargo test --workspace --locked -- --test-threads=1

# Multi-language SDK suites (each verifies shared spec/vectors/)
node --test packages/ts/test/*.test.mjs
PYTHONPATH=packages/python/src python3 -m unittest discover -s packages/python/tests
(cd sdk/go && go test -race ./...)
```

## License

[Apache License 2.0](LICENSE).

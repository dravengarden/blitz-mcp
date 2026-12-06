# Blitz MCP v2 — Modern Composable MCP Library Plan

Status: Approved Execution Plan (`v2` integration branch)
Protocol Baseline: MCP `2026-07-28` (Stateless Core + Official Extensions) + Opt-In Experimental `2027-03-30`

## 1. Goal & Non-Goals

### Goal

Evolve Blitz MCP into an ultra-high-quality, maximally composable, zero-lock-in **MCP `2026-07-28`** (+ opt-in experimental **`2027-03-30`**) **Server + Client library** with first-class parity across **TypeScript, Rust, Go, and Python**, complemented by:

- A 4×4 cross-language interoperability matrix (`TS` / `Rust` / `Go` / `Python` clients × servers) and official `modelcontextprotocol/conformance` integration.
- Industry-standard reference integrations and token-efficient agent examples.
- An evidence-disciplined, 8-chapter book-ready frontier knowledge base (`knowledge/` + `book/OUTLINE.md`).
- Six self-hosted Agent Skills (`skills/`) compliant with SEP-2640 (`io.modelcontextprotocol/skills`).
- A refreshed official website (`site/`).

### Non-Goals

- **No SDK forks**: all four languages layer cleanly on top of the official MCP SDKs.
- **No legacy protocol compatibility**: zero `2025-11-25` through `2024-11-05` handshake/session code (`initialize`, `Mcp-Session-Id`, HTTP+SSE, deprecated Roots/Sampling/Logging/DCR).
- **No proprietary wire protocol or forced tool surface**: no mandatory `status`/`read`/`execute`/`receipt` tool names or custom `manifest.json`. Legacy v0.1 CodeAct sandbox work remains archived on `release/v0.1` (`v0.1.1`).
- **No paid live-LLM benchmark execution** in this build cycle (keep deterministic 0-token test harnesses, conformance checks, and 4×4 interop).
- **No private references**: all code, docs, vectors, examples, skills, and fixtures in this Apache-2.0 repository must contain zero private hosts, internal project names, credentials, or non-synthetic transcripts.

---

## 2. Core Decisions

### D1. Version Evolution & v0.1 Preservation

- Archive the v0.1 baseline at `release/v0.1` (tag `v0.1.1`) so existing v0.1 consumers pinned to historical commits remain unaffected.
- Build v2 cleanly on branch `v2` before merging to `main`.

### D2. Pure `2026-07-28` Core + Opt-In Experimental `2027-03-30`

- Default builds target the released **`2026-07-28`** stateless core and official extensions exclusively.
- Upcoming **`2027-03-30`** draft updates and experimental extensions are strictly isolated behind explicit opt-in boundaries:
  - Draft changes: `draft-ietf-oauth-client-id-metadata-document-03` compliance, restored optional `_meta` on `CreateMessageRequestParams`, `ElicitRequestFormParams`, `ElicitRequestURLParams`, `ElicitResult`, and `ListRootsResult`.
  - Experimental extensions: `io.modelcontextprotocol/files` (metadata-first + `upload_required` out-of-band transfers), `io.modelcontextprotocol/interceptors` (SEP-2624 validators/mutators), `io.modelcontextprotocol/events` (SEP-3415 event streams), `io.modelcontextprotocol/variants` (SEP-2053 negotiated response/schema variants), and `io.modelcontextprotocol/filesystems`.
  - Opt-in entrypoints:
    - Rust: Cargo feature `experimental-2027-03-30`
    - TypeScript: subpath `blitz-mcp/experimental/2027-03-30`
    - Go: package `github.com/dravengarden/blitz-mcp/sdk/go/experimental/v20270330`
    - Python: module `blitz_mcp.experimental.v2027_03_30`

### D3. Official SDK Foundations (Zero Fork)

- **TypeScript**: `@modelcontextprotocol/server@2.4.x` + `@modelcontextprotocol/client@2.4.x` + `zod@4.6.x`
- **Rust**: `rmcp = "3.12.1"` + `schemars` (JSON Schema 2020-12) + `tower`
- **Go**: `github.com/modelcontextprotocol/go-sdk@v1.9.0`
- **Python**: `mcp>=2.3.0` + `pydantic>=2` + `anyio`

### D4. Composable 9+1 Module Architecture

Every language exposes orthogonal modules that users compose independently on top of the official SDK:

1. **`skills` (`io.modelcontextprotocol/skills`, SEP-2640 Final)**:
   - Multi-source providers (directory, embedded FS, dynamic generators).
   - YAML frontmatter parsing for `SKILL.md`, `skill://` URI scheme, canonical file manifests with byte sizes and SHA-256 digests (`"dynamic"` when generated).
   - Standard RPC & resource handlers: `skills/list`, `skills/get`, `resources/read`, and optional `resources/directory/read` (`directoryRead` capability).
   - Per-request/per-tenant filtering that automatically sets `cacheScope: "private"`.
   - Client-side lazy loader with mandatory SHA-256 verification against the manifest and digest-change approval invalidation hooks.
2. **`resources` (`2026-07-28` Core)**:
   - Static resources + RFC 6570 URI template routing, path traversal/scheme/byte-size guards, and streaming/text/blob handling.
   - **Automatic Large-Output Overflow Middleware**: when a `tools/call` result exceeds a configurable byte/token threshold, spills the full payload to a pluggable TTL/ephemeral store and returns a compact structured summary + standard `resource_link` (with optional slice URI template).
   - Native SEP-2549 caching hints (`ttlMs`, `cacheScope: "public" | "private"`).
   - Unified `subscriptions/listen` engine issuing `_meta["io.modelcontextprotocol/subscriptionId"]` and routing filtered `resourcesListChanged` / `resourceSubscriptions` updates.
3. **`discovery`**:
   - `server/discover` implementation and client negotiation helpers.
   - SEP-2127 Server Cards (`<mcp-url>/server-card`) and domain-wide `/.well-known/ai-catalog.json` emitters/validators.
   - Official MCP Registry `server.json` manifest helpers and validation.
   - Deterministic `tools/list` ordering + schema byte-budget checks for prompt-cache stability.
   - Streamable HTTP routing header mirroring (`Mcp-Method`, `Mcp-Name`).
4. **`mrtr` (SEP-2322 Multi Round-Trip Requests + Elicitation)**:
   - Stateless `resultType: "input_required"` support for Form Mode and URL Mode elicitation.
   - AEAD/HMAC-signed stateless continuation tokens bound to caller identity/principal, tool/method name, and TTL.
5. **`tasks` (SEP-2663 `io.modelcontextprotocol/tasks`)**:
   - `resultType: "task"` lifecycle state machine supporting `tasks/get`, `tasks/update`, and cooperative `tasks/cancel`.
   - Pluggable `TaskStore` abstraction with built-in Memory and SQLite adapters across all four languages.
6. **`security`**:
   - OAuth 2.1 Resource Server verification hooks: RFC 8707 audience/Resource Indicator checks, RFC 9207 `iss` validation, step-up `insufficient_scope` responses, CIMD (`draft-03` in experimental / `draft-00` in stable), DPoP proof verification hook, and RFC 8693 Token Exchange interface.
   - Client-side SHA-256 Lockfile Pinning over `tools/list`, `server-card`, and SEP-2640 `skills` manifests (fails closed on unexpected schema/instruction drift).
   - Static CI/development auditors: provider strict-mode JSON Schema compatibility linter, tool annotation consistency checks, and metadata hygiene scanner.
7. **`observability`**:
   - SEP-414 `_meta` W3C Trace Context (`traceparent`, `tracestate`, `baggage`) propagation.
   - OpenTelemetry GenAI/MCP semantic convention spans, metrics, and bounded-enum zero-leakage telemetry sinks.
8. **`ui` (`io.modelcontextprotocol/ui`, MCP Apps Stable)**:
   - Dual-track output helpers returning sandboxed interactive HTML UI resources (with strict CSP metadata) for human users alongside compact `structuredContent` summaries for models.
9. **`client`**:
   - Composable `2026-07-28` client combining Server Card / `server/discover` pre-discovery, `ttlMs`/`cacheScope`-aware response caching, verified Skills loading, lazy `resource_link` fetching, `subscriptions/listen` consumption, MRTR state machine, Tasks polling/cancellation, W3C trace injection, and Lockfile pinning.
10. **`experimental/2027-03-30`**:
    - Explicit opt-in module for `2027-03-30` draft schema changes and experimental extensions (`files`, `interceptors`, `events`, `variants`, `filesystems`).

### D5. Language Toolchains & Quality Bars

- **TypeScript (`packages/ts`)**: Node 24, `tsgo`, `strict` + `exactOptionalPropertyTypes` + `noUncheckedIndexedAccess` + `noImplicitOverride` + `isolatedDeclarations`, zero `any`, branded nominal IDs (`SkillUri`, `Sha256Digest`, `ContinuationToken`, `TaskId`, `SubscriptionId`), compile-time RFC 6570 template parameter type inference, 100% tree-shakeable subpath exports, `oxlint`, `oxfmt`, `publint`/`attw`.
- **Rust (`crates/`)**: Rust `1.99.1`, `edition = "2024"`, `resolver = "3"`, `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, `clippy::pedantic`, Tower-composable service/middleware layers, zero-copy/bounded parsing, and decoupled per-domain crates (`blitz-protocol`, `blitz-skills`, `blitz-resources`, `blitz-discovery`, `blitz-mrtr`, `blitz-tasks`, `blitz-security`, `blitz-observability`, `blitz-ui`, `blitz-client`, top-level `blitz-mcp` facade).
- **Go (`sdk/go`)**: Go `1.25+`, idiomatic generics for typed handlers/templates/stores, native `fs.FS` / `embed.FS` support for Skills and Resources, explicit `context.Context` propagation everywhere, `go vet`, `go test -race`, and `golangci-lint` strict.
- **Python (`packages/python`)**: Python `>=3.12`, PEP 695 type parameters, `Protocol` + `@dataclass(frozen=True, slots=True)` + Pydantic v2 strict validation, `py.typed`, zero `Any` in public APIs, async-first (`anyio`), `basedpyright` strict + `ruff` + `pytest`.

---

## 3. Orthogonal Wave & Task Breakdown

### Wave 1 — Foundations

- **`t1` — Skeleton, 4-Language Nix Toolchain, Spec Schemas & Conformance Vectors**
  - **Owns**: `flake.nix`, `flake.lock`, `AGENTS.md`, `conformance/**`, `spec/**`, `.github/workflows/ci.yml`, `.github/workflows/spec.yml`, `tools/check_conformance.py`
  - **Executor**: `codex/sol-6-2-max`
  - **Verify**: `nix develop -c python3 tools/check_conformance.py && nix flake check --no-build`

### Wave 2 — Four-Language Core Libraries (Depends on `t1`; parallel max 3)

- **`t2` — TypeScript Server + Client Library** (`packages/ts/**`)
  - **Executor**: `codex/sol-6-2-max`
  - **Verify**: `cd packages/ts && nix develop ../.. -c sh -c "tsgo --noEmit && oxlint && oxfmt --check && npm test && npm pack --dry-run"`
- **`t3` — Rust Server + Client Workspace** (`Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `crates/**` excluding `crates/blitz-security/**`)
  - **Executor**: `codex/sol-6-2-max`
  - **Verify**: `nix develop -c sh -c "cargo fmt --all -- --check && cargo clippy --workspace --all-targets --all-features --locked -- -D warnings && cargo test --workspace --all-features --locked && cargo test -p blitz-mcp --no-default-features --locked"`
- **`t4` — Go Server + Client Module** (`sdk/go/**` excluding `sdk/go/security/**`)
  - **Executor**: `codex/sol-6-2-medium`
  - **Verify**: `cd sdk/go && nix develop ../.. -c sh -c "go vet ./... && go test -race -v ./... && golangci-lint run"`
- **`t5` — Python Server + Client Package** (`packages/python/**` excluding `packages/python/src/blitz_mcp/security/**`, `packages/python/tests/test_security*`)
  - **Executor**: `codex/sol-6-2-medium`
  - **Verify**: `cd packages/python && nix develop ../.. -c sh -c "ruff check . && ruff format --check . && basedpyright && pytest -v"`

### Wave 3 — Security, 4×4 Interop/Harness, and Examples (Depends on `t2`–`t5`)

- **`t6` — Cross-Language Security, Auth & Lockfile Pinning**
  - **Owns**: `crates/blitz-security/**`, `crates/blitz-mcp/Cargo.toml`, `crates/blitz-mcp/src/**`, `Cargo.toml`, `Cargo.lock`, `packages/ts/src/security/**`, `packages/ts/test/security*`, `packages/ts/package.json`, `packages/ts/src/index.ts`, `sdk/go/security/**`, `packages/python/src/blitz_mcp/security/**`, `packages/python/tests/test_security*`
  - **Executor**: `antigravity/claude-opus-high` (fallback `claude-code/opus-high`)
  - **Verify**: all four language security test suites, `conformance/security` vectors, and strict lint/typecheck gates pass with exit 0.
- **`t7` — 4×4 Interop Matrix, Official Conformance & 0-Token Benchmark Harness**
  - **Owns**: `benchmarks/**`, `eval/**`, `tools/**` (excluding `tools/check_conformance.py`)
  - **Executor**: `codex/sol-6-2-medium`
  - **Verify**: `nix develop -c sh -c "python3 -m unittest discover -s benchmarks -v && python3 tools/run_interop_matrix.py"` (0-token harnesses only; no paid live-LLM runs).
- **`t8` — Four Industry-Standard Integrations & High-Efficiency Examples**
  - **Owns**: `examples/**` (`ts-edge-skills-resources`, `rust-ops-mrtr-tasks`, `go-gateway-registry`, `python-apps-a2a`)
  - **Executor**: `codex/sol-6-2-medium`
  - **Verify**: each example's build, strict lint/typecheck, and zero-key local smoke test exits 0.

### Wave 4 — Book-Ready Knowledge Base, Self-Hosted Skills, Docs & Website (Depends on Wave 3)

- **`t9` — 8-Chapter Knowledge Base, Book Outline, 6 Agent Skills & Docs**
  - **Owns**: `knowledge/**`, `skills/**`, `docs/**`, `book/**`, `README.md`
  - **Executor**: `codex/sol-6-2-medium`
  - **Verify**: `nix develop -c python3 tools/check_knowledge.py && nix develop -c python3 tools/check_conformance.py --skills-dir skills/`
  - **Book Spine (`knowledge/` + `book/OUTLINE.md`)**:
    1. Ch 1 — Stateless MCP `2026-07-28` Architecture & Edge Scalability
    2. Ch 2 — Skills over MCP (SEP-2640): Progressive Workflows & Integrity
    3. Ch 3 — Resources over MCP: URI Templates, `resource_link` Overflow & `subscriptions/listen`
    4. Ch 4 — Discovery, Server Cards, Registry (`server.json`) & Prompt-Cache Economics
    5. Ch 5 — Stateless Human-in-the-Loop (MRTR), Tasks (`io.modelcontextprotocol/tasks`) & MCP Apps (`ui`)
    6. Ch 6 — Supply-Chain Security: Tool/Skill Pinning, OAuth 2.1, RFC 8707, CIMD & DPoP
    7. Ch 7 — Observability (SEP-414), Deterministic Conformance & Multi-Paradigm Tradeoffs
    8. Ch 8 — Frontier `2027-03-30`: Out-of-Band Files, Interceptors, Events & Variants
- **`t10` — Official Website Refresh (`site/**`)**
  - **Owns**: `site/**`
  - **Executor**: `antigravity/gemini-neon-high`
  - **Verify**: static link/asset checks plus desktop and mobile headless browser rendering and zero console errors, preserving the existing brand logo, system theme default, and white top header bar.

### Wave 5 — Final Verification Gate

- Run the full combined 4-language build/lint/typecheck/test suite, `tools/check_conformance.py`, `tools/check_knowledge.py`, `tools/run_interop_matrix.py`, and all four example smoke tests on `v2-integration` before reporting completion and requesting explicit user approval to merge/push/publish.

# Blitz MCP v2 documentation

Composable server and client libraries for released **MCP 2026-07-28**
with separately opted-in **2027-03-30** projections. The documentation
describes the current source and its tested profile, not a claim that
every upstream protocol feature or client is supported.

## Start here

1. [Quickstart](guides/quickstart.md) — Pinned Nix shell, SDK build and
   local integration in TypeScript, Rust, Go or Python.
2. [Architecture](guides/architecture.md) — Stateless discovery, official
   SDK boundaries, orthogonal modules and explicit state ownership.
3. [Surface design and v0.1 migration](guides/surface-and-migration.md) —
   Standard typed tools, selective context, replacing legacy sessions
   and preserving application contracts.
4. [Application writes, approvals and recovery](guides/writes-and-receipts.md) —
   MRTR, task persistence, cancellation, idempotence and uncertain effects.
5. [Packaging and releases](guides/packaging-and-releases.md) — Exact pins,
   native gates, release/preview boundaries and publication readiness.

## Language SDKs

| Language | API/build guide | Runnable integration |
| --- | --- | --- |
| TypeScript | [packages/ts](../packages/ts/README.md) | [Edge Skills and resources](../examples/ts-edge-skills-resources/README.md) |
| Rust | [crates/blitz-mcp](../crates/blitz-mcp/README.md) | [Operations, MRTR and Tasks](../examples/rust-ops-mrtr-tasks/README.md) |
| Go | [sdk/go](../sdk/go/README.md) | [Inventory gateway and Registry](../examples/go-gateway-registry/README.md) |
| Python | [packages/python](../packages/python/README.md) | [MCP Apps, A2A and opt-in draft](../examples/python-apps-a2a/README.md) |

[All examples and smoke commands](../examples/README.md). Use the
actual SDK guides for signatures and feature-specific codec/transport
limitations. There is no mandatory Rust sidecar for other languages.

## Specifications and verification

- [Shared profile and upstream references](../spec/README.md) —
  released/draft JSON Schema 2020-12, supported subset.
- [Conformance corpus](../conformance/README.md) — positive/negative
  vectors, local canonical encoding, full-suite digests and Skills
  directory validation.
- [Interop and tools](../tools/README.md) — 4×4 stable HTTP matrix,
  explicit stdio and method coverage, separate preview tests, pinned
  official conformance referee, local observation.
- [Deterministic benchmarks](../benchmarks/README.md) and
  [offline evaluation](../eval/README.md) — authored synthetic cases,
  context byte models and independently checked replay.
- [Evals toolbox](evals.md) and [field observation](field-observation.md) —
  what each evidence tier can support, bounded telemetry, paired and
  in-situ analysis.

## Learn and design

- [Eight-chapter knowledge base](../knowledge/INDEX.md) and
  [book outline](../book/OUTLINE.md) — stateless architecture, Skills,
  resources, discovery/caching, MRTR/Tasks/Apps, security, evidence and
  experimental frontier.
- [Skills](skills.md) — self-host the six SEP-2640 workflows and verify
  static manifests across the four SDKs.
- [Supply-chain and auth](../knowledge/supply-chain-and-auth.md) —
  lockfiles, OAuth 2.1, resource binding, issuer, CIMD and DPoP hooks.
- [Experimental 2027-03-30](../knowledge/frontier-2027-03-30.md) —
  isolation, file transfers, interceptors, events, variants and virtual
  resource operations.

## Decisions and roadmap

- [Architecture decision records](adr/README.md) — including
  [ADR 0008](adr/0008-opt-in-codeact-and-broker.md) for the opt-in
  `blitz-mcp/codeact` and `blitz-mcp/broker` TypeScript modules.
- [Roadmap and version policy](roadmap.md).
- [Approved v2 execution plan](plan-v2-modern-mcp.md) — the architectural
  intent and wave ownership; not a substitute for the actual SDK
  coverage and test reports.

## Historical v0.1 archive

The previous CodeAct sandbox/sidecar, custom manifest, writes/receipts and
mixed-era MCP protocol are **not** part of v2. See the complete
[v0.1 docs on release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1/docs)
and the archived [v0.1.1 tag](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1).
Old documentation locations in this tree are archive pointers where
appropriate; do not use historical paths or native experiment commands
for v2.

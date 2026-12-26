# Blitz MCP documentation

Give agents a large API through one small MCP tool, on composable libraries for
stateless **MCP 2026-07-28**.

## Start here

1. [Quickstart](guides/quickstart.md) — a CodeAct server first, then
   integration in TypeScript, Rust, Go or Python.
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

- [Architecture decision records](adr/README.md). Start with
  [0009: CodeAct first](adr/0009-codeact-first.md),
  [0010: the portable engine](adr/0010-portable-codeact.md) and
  [0008: containment and the broker](adr/0008-opt-in-codeact-and-broker.md).
- [Roadmap and version policy](roadmap.md).
- [Archive](archive/README.md) — earlier plans and v0.1 pointers.

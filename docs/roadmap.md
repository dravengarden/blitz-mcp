# Roadmap and version policy

## Contract for v2

- The released default is stateless MCP **2026-07-28**, built on
  exactly pinned official TypeScript, Rust, Go and Python SDKs.
  Optional extensions are negotiated; no legacy compatibility
  handshake, session-based fallback, custom tool surface or SDK fork.
- The **2027-03-30** draft is isolated behind the experimental
  feature/subpath/package/module and explicit preview enablement.
  Use the `next` channel for draft rollout. Projected draft schemas
  and live extension demonstrations over the pinned released
  transport are not final-protocol support.
- The v0.1 CodeAct implementation is archived on
  [release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1)
  (tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).
  Existing consumers stay pinned; v2 is an incompatible architecture.
- Exact dependency pins, shared conformance and model-free verification
  gate changes. No paid live inference or raw production data belongs
  in this release cycle.

## Implementation and gates

This is the scope of the [approved v2 integration plan](plan-v2-modern-mcp.md).
Source/fixture availability is not a substitute for a test report on
the exact integrated revision.

| Plan wave | Source deliverable | Verification / next gate |
| --- | --- | --- |
| 1 — Foundations | Pinned four-language Nix shell, stable/draft schemas, conformance vectors | Local checker, digest and isolation tests; nix flake check |
| 2 — Core libraries | Independent skills, resources, discovery, MRTR, tasks, security integration, observability, UI and client adapters | Strict native builds, lint/typecheck and tests in each language |
| 3 — Security, verification and examples | Auth/lockfile/static audit modules, deterministic byte/replay harness, 4×4 interop, official referee wrapper, four reference integrations | Native security suites, matrix and examples; retain supported-coverage notes |
| 4 — Knowledge, Skills, docs and site | Eight book chapters, six self-hosted workflows and modern guides; separate website refresh | Knowledge/Skills validators, source/link hygiene, website checks |
| 5 — Integrated gate | Combined source on the v2 integration branch | Run all native gates, shared checks, interop and smokes on the merged revision before requesting a release decision |

## Release readiness and future work

The current [packaging guide](guides/packaging-and-releases.md) identifies
publication readiness work separately from library behavior. Do not
publish example Registry placeholders or infer registry availability
from package metadata. Existing v0.1 tags and clients remain untouched.

Keep explicit limits visible: current interop has documented stdio
and named-method coverage, some alternate-result adapters compensate
for upstream codec gaps, and draft projections are not a full future
transport release. Improve these only with pinned upstream updates and
new conformance evidence. Re-evaluate proposals when finalized; test
stable-disable behavior throughout.

Future optimization candidates include client-specific loading and
PTC comparisons, shared-store and replica performance, and independently
reviewed client capability evidence. Promote only scoped claims under
the [knowledge evidence policy](../knowledge/INDEX.md); an authored
byte benchmark or a dry-run referee is not powered empirical evidence.
Any actual live study requires a separate preregistration and approval.

The final integrated verification and an explicit release-maintainer
decision precede merge/push/publication; this roadmap schedules no
live model studies, credentials or publishing actions.

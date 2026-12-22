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

## Now

1. Publish 2.0.0 to npm and crates.io; see
   [packaging and releases](guides/packaging-and-releases.md).
2. A stronger CodeAct runner than `bwrapSandbox`, with seccomp and cgroup limits.
3. CodeAct in Rust, after its error shape, help and catalog digest have shared
   conformance vectors.

TypeScript and Rust are the primary SDKs. Go and Python follow the shared
conformance corpus. New 2027-03-30 draft work is paused until the draft is final.

## Later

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

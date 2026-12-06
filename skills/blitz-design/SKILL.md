---
name: blitz-design
description: Design a composable stateless MCP 2026-07-28 service or client; choose typed tools, verified Skills, resources, input, tasks and UI by workload, permissions and measured context cost.
license: Apache-2.0
---

# Design a Blitz v2 surface

Use when adding an MCP integration, designing its tool/resource catalog, or
deciding whether a smaller presentation is worthwhile. Do not prescribe a
CodeAct runner, mandatory tool names or an entire library facade by default.

## Inputs

Identify the intended workload, allowed operations and their effects, target
SDK/client versions, read/result sizes, fan-out, latency/freshness needs,
authorization views, human interaction and persistence requirements. Mark
missing information as assumptions or unknowns, not measured facts.
Determine which extensions the actual clients can negotiate. A product
name and a Server Card alone do not establish support.

## Procedure

1. Start with ordinary typed tools on the pinned official SDK (TypeScript,
   Rust, Go or Python). Use per-request protocol version and capabilities,
   live `server/discover`, strict stateless HTTP or stdio. Do not add
   legacy initialization or a session fallback.
2. Describe each permitted operation with narrow input/output schemas,
   accurate side-effect annotations and short, useful descriptions.
   Sort tool names deterministically and set an explicit schema-byte
   budget. Review provider strict-output schemas separately from MCP
   validity. Use authored examples only.
3. Move workflow instructions to a verified static Skills bundle if
   they are reused. Negotiate `io.modelcontextprotocol/skills`, plan
   selective list/get/read, pin the manifest, and verify all loaded bytes.
   Dynamic entries are not content-bound approval. Filter personalized
   views and make them private.
4. Use bounded resource URIs/templates for data that can be read on demand.
   Choose byte limits, TTL, authorization scope, overflow threshold and
   a store reachable from the required replicas. Advertise the compact
   result shape and fetch links only when useful. Use
   `subscriptions/listen` with explicit filter, correlation and reconnect
   invalidation for live freshness.
5. If a human must decide, use MRTR Form/URL input and authenticated
   continuation state; reauthorize and bind the request on resume.
   Use Tasks only for work that outlives the RPC; persist before
   returning a handle and define cooperative cancellation/recovery.
   For UI, keep the sandboxed app resource and compact model result
   separate. The host owns consent, authorization and app rendering.
6. Define authoritative state owners, verifier hooks, lockfile review and
   drift policy, bounded telemetry and per-tenant budgets before adding
   features. Choose stable modules independently; isolate 2027-03-30
   draft experiments behind explicit preview opt-in.
7. Compare alternative presentations under identical permissions and
   operation contracts. Inspect [the decision matrix](references/decision-matrix.md)
   only when comparing paradigms or assigning state. Use deterministic
   checks first; actual token/latency/agent-effect claims need controlled
   evidence.

## Local verification

If a Blitz v2 checkout and a command runner are available, from its root:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 tools/measure_surface.py
nix develop --no-update-lock-file -c python3 benchmarks/run.py --codeact
```

Use `spec/README.md`, `knowledge/stateless-architecture.md`,
`knowledge/resources-over-mcp.md` and
`knowledge/discovery-and-prompt-cache.md` for the shared contract;
the SDK READMEs and `examples/README.md` give the actual APIs and
reference servers. These are local checkout paths, not fetchable files
of this skill. If remote-loaded, read the attached reference only
through its held verified manifest; use available authorized evidence
and report any checks not run.

## Output

Return an architecture decision with version/extension choices, minimal
ordered catalog and budgets, request/data/state flow, trust boundary,
comparison hypothesis, test plan with negative cases, and evidence gaps.
Name both proposed and rejected modules with reasons. Do not claim
model savings, client support or release readiness from a byte model.
Do not deploy, authorize, transfer private data or run paid evaluations.

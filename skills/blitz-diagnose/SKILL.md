---
name: blitz-diagnose
description: Diagnose Blitz v2 MCP contract, discovery, resource, skill, task or context-cost regressions using bounded local evidence before proposing changes.
license: Apache-2.0
---

# Diagnose before redesigning

Use when a modern MCP integration fails discovery or calls, leaks scope,
returns too much data, repeatedly loads definitions, loses task state or
appears inefficient. Work against the pinned released contract first.
A reported symptom is not a confirmed cause.

## Procedure

1. Identify the affected SDK and peer versions, transport, negotiated
   extensions, expected method/result type and trusted authorization
   view. Capture only allowlisted diagnostics, counts and synthetic
   values. Keep real transcripts, credentials, URIs and identifiers out
   of any published artifact.
2. Establish a smallest authorized synthetic case. Run the shared checker
   and the affected SDK/reference example's tests. Check exact per-request
   `params._meta` version and capabilities; for HTTP, check
   `Mcp-Method`, `Mcp-Protocol-Version` and applicable `Mcp-Name`
   against the RPC. Do not fall back to `initialize` or a session ID.
3. Classify the failure by boundary: transport, metadata/negotiation,
   schema, identity/scope/integrity, application state, stream freshness
   or presentation. Read [the failure map](references/failure-map.md)
   when isolating an ambiguous symptom. Verify refusal paths as well
   as an authorized happy path.
4. For Skills, compare a held manifest with verified raw bytes,
   frontmatter, origin and scope; invalidate on drift. For resources,
   compare decoded bytes, root/authorization, TTL and cache key;
   distinguish a compact resource link from a missing result.
   For streams, check acknowledgment/filter intersection and correlation;
   invalidate and re-read after loss.
5. For MRTR, distinguish pending input from an RPC error; validate opaque
   continuation binding, expiry, original arguments and response keys.
   For Tasks, inspect persisted status and cancellation separately
   from the initial result. Never infer an effect from a lost reply; do
   not repeat a side-effecting operation without a tested reconciliation
   policy.
6. For cost regressions, measure ordered list/schema bytes and a synthetic
   presentation or replay. Separate backend operations, RPCs, loaded
   descriptors, model turns and actual model usage (if independently
   available). A stable prefix digest is not a provider cache hit.
   Do not change the surface solely because one byte estimate is smaller.
7. Propose the smallest scoped change that addresses the evidenced cause
   and a regression check. Preserve stable isolation, permissions and
   schema contracts. A rejected authorization/integrity check is a
   protective outcome, not something to bypass.

## Local verification

From a local v2 checkout, where tools and pinned Nix shell are available:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py
nix develop --no-update-lock-file -c python3 tools/measure_surface.py
nix develop --no-update-lock-file -c python3 eval/replay/runner.py --split dev
```

Use `tools/README.md` and the affected language README for exact
loopback commands and coverage. `knowledge/observation-and-ab-flywheel.md`
and `docs/field-observation.md` explain evidence boundaries. If no checkout
or runner is available, use provided synthetic evidence and clearly mark
unexecuted checks. Load the bundled reference only after manifest
verification.

## Output

Return the reproduced symptom (synthetic or summarized), expected versus
observed behavior, confidence and evidence references, ruled-out causes,
one prioritized fix, and requirements for its regression tests. Stop
and report unsafe or uncertain authority/effects instead of testing real
mutations, using real log contents, expanding access or running paid models.

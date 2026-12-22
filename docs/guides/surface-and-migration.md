# Surface design and migration to Blitz v2

Blitz v2 does not expose a proprietary surface. Keep an application's
ordinary typed MCP tool names and choose presentation features according
to the workload and actual client support. The architectural change from
v0.1 is intentionally breaking: migrate business contracts deliberately
or keep the historical service pinned to its archive.

## Start small, measure the whole interaction

Expose the smallest useful set of typed operations under the intended
permissions. Keep input/output contracts honest, names and ordering
deterministic, descriptions useful rather than long manuals, and enforce
a canonical schema-byte budget. Validate application schemas and run
the static strict-output/annotation audits; strict-mode compatibility
is a provider subset, not every valid MCP schema.

| Workload | Candidate presentation |
| --- | --- |
| Large read API, or several calls with large intermediate data | [CodeAct](../../packages/ts/README.md#codeact): one tool, typed read-only SDK, program runs beside the data. Needs a runner suited to who writes the programs; see [ADR 0008](../adr/0008-opt-in-codeact-and-broker.md) |
| Few predictable typed operations | Flat direct MCP tools |
| Large catalog and a client with demonstrated loading | Native client tool search/deferred descriptors |
| Fan-out and large intermediate data | Native client programmatic tool calling, if supported, with strict structured outputs and the same scope |
| Repeated instruction workflows | Verified SEP-2640 Skills; lazy entrypoint/references |
| Large optional data | Bounded resources, overflow links and slices |
| Human interaction or long work | MRTR or negotiated Tasks and optional Apps |

There is no universal tool-count threshold. Compare equal operations,
permissions, backend outcomes and presentation costs. The deterministic
[benchmarks](../../benchmarks/README.md) count exact modeled bytes, not
provider token usage or success. Extra tool discovery can add model
turns, and a followed resource link can cost more than inline output.
See the [multi-paradigm chapter](../../knowledge/observation-and-ab-flywheel.md)
and [blitz-design](../../skills/blitz-design/SKILL.md).

## Historical mapping

The original v0.1 CodeAct library is on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).
Its native tests, profile, manifest, sandbox and write/receipt
semantics are not current v2 contracts.

| v0.1 concept | v2 design | Important difference |
| --- | --- | --- |
| Legacy or dual-era initialization/session binding | Stateless `server/discover`, per-request version/capabilities | No `initialize`, `Mcp-Session-Id`, persistent legacy HTTP+SSE or fallback |
| Custom manifest, generated API and revisioned help | Ordered typed `tools/list`, Skills, resources and public discovery documents | Standard methods and content manifests; no proprietary help renderer |
| Mandatory read/execute/status/receipt surface, direct shortcuts | Application-specific typed tools | No forced runner, dispatch names or historical presets |
| Sandbox runtime, supervisor and thin SDK sidecars | Independent server/client libraries on official SDKs | Read-only programs are available from `blitz-mcp/codeact`; no sidecar contract |
| Scoped writes with staged transaction/receipt semantics | Application-specific effects; MRTR for human input, Tasks for durable work | No implicit equivalent transaction or exactly-once guarantee |
| SDK document or large inline payload | Verified skill references or bounded resource links | File approval and read/TTL scope verified independently |
| Connection-oriented cache or notifications | SEP-2549 result caching and `subscriptions/listen` | Explicit full authorization context, acknowledgment, correlation and reconnect invalidation |
| Preview flags for legacy surface experiments | Separate 2027-03-30 feature/subpath/package/module | Draft profile never enters the released default |

If existing consumers depend on the historical CodeAct sandbox, retain
that separately pinned service until a reviewed redesign preserves the
required execution and authorization boundaries. Do not emulate
historical guarantees by renaming a normal MCP tool.

## Migration sequence

1. **Inventory.** Record the old operation allowlist, data/effect
   contracts, scopes, lifecycle, storage, recovery policy and client
   versions; freeze a baseline and rollback pin. Separate contracts
   your own application must preserve from the old transport.
2. **Stand up a modern service boundary.** Pick a pinned official SDK
   in [TS, Rust, Go or Python](../INDEX.md#language-sdks) and implement
   the released lifecycle. Check version/capabilities on every request;
   verify HTTP mirrors and authorization before dispatch. Unsupported
   peers remain unsupported, never silently downgraded.
3. **Port one narrow read workflow.** Register ordinary typed tools and
   return bounded structured data. Validate the schemas against the
   shared profile and appropriate strict-output subset. Keep ordering
   deterministic. Add verified Skills or resource templates where
   warranted; review all list/get/read views.
4. **Port state and side effects separately.** Retain application
   transaction/idempotence, consent and reconciliation semantics.
   Plan continuation binding, task persistence, cancellation and
   worker recovery explicitly. A task ID and MRTR token are not
   historical receipts. See [writes and recovery](writes-and-receipts.md).
5. **Complete trust and freshness policy.** Bind reviewed lockfile pins
   to origin/scope, check grants on every access, partition caches,
   expire linked data, handle subscription loss and configure bounded
   exporters. Do not copy credentials, raw logs or private manifests
   into the new tree.
6. **Migrate clients against actual behavior.** Negotiate optional
   extensions and result codecs. Some SDKs need separate Tasks
   adapters; some interop pair/header coverage is limited. Read the
   [matrix coverage](../../tools/README.md). If a host lacks an
   optional feature, use a separately designed ordinary tool path
   where safe; do not fake support or restore a legacy handshake.
7. **Verify a staged rollout locally.** Run native tests, deterministic
   checks, replay, interop and the relevant smoke sample. Record
   any unsupported paths and preserve rollback state. Only introduce
   opt-in draft features after stable checks pass; check that disabling
   them returns the original released capabilities.

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 tools/check_knowledge.py
nix develop --no-update-lock-file -c python3 eval/replay/runner.py --split dev
nix develop --no-update-lock-file -c python3 tools/run_interop_matrix.py
```

Migration evidence must show authorized success and intended denials,
not just smaller context. Use the
[blitz-migrate-v2 skill](../../skills/blitz-migrate-v2/SKILL.md) for a
reviewable old-to-new mapping. Release and publication are separate
decisions; see [packaging](packaging-and-releases.md).

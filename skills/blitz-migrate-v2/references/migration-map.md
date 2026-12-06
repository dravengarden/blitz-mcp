# Migration map

| Historical assumption | v2 replacement | Preserve deliberately |
| --- | --- | --- |
| initialize, session ID, legacy HTTP+SSE | server/discover, per-request metadata, strict modern HTTP/stdio | Version and capability check on each request |
| Custom manifest, revisioned help and generated API | Standard typed tool catalog, SEP-2640 Skills and resource templates | Reviewed schema/metadata, pinning, authorized discovery view |
| CodeAct read and direct shortcuts | Ordinary typed tools, optional client search/PTC, bounded linked data | Input/output and read permissions at every operation |
| Universal execute/receipt and staged writes | Application-specific typed tools plus explicit consent or durable Task where needed | Transaction scope, idempotence, effect record and reconciliation |
| Connection-oriented grants/caches | Verified per-request grant and whole authorization partition | TTL and revocation policy |
| Persistent notification channel | Explicit subscriptions/listen filters and correlation | Re-read on loss; no assumed session recovery |
| Core/sidecar/program-supervisor tooling | Official SDK plus independent Blitz modules | Existing sandbox users remain on audited historical release until redesign |
| Mixed protocol eras | Released 2026-07-28 only; separately opted-in draft | No automatic compatibility or experimental advertisement |

Module paths: TypeScript blitz-mcp subpaths, Rust independent crates and
facade features, Go sdk/go domain packages, Python blitz_mcp domain
modules. Their official SDKs own transport and JSON-RPC. Do not invent
a new universal wire envelope.

Verify against the local spec and conformance directories. Preserve
historical references via the public release/v0.1 archive (v0.1.1),
not paths that were removed from the v2 tree.

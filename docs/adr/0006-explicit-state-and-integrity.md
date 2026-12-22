# ADR 0006: Explicit state, integrity and application authority

Status: accepted for v2 ([plan D4](../archive/plan-v2-modern-mcp.md)).
Supersedes [ADR 0001](0001-read-path-first.md) for the v2 wire surface.

## Context

Stateless requests can still reference mutable data, instructions,
human decisions and long-running work. Implicit connection state,
unreviewed catalog changes and presentation-dependent access checks
make these references hard to verify or recover.

## Decision

Keep state with its domain: immutable Skills manifests and verified
bytes; root- and byte-bounded resource providers; private TTL overflow
stores; scoped caches and filtered subscription streams;
authenticated, expiring continuation state; persistent Task records.
The host owns business authorization, verifier and replay hooks,
job scheduling, consent, UI sandboxing and transactional effects.

Use reviewed SHA-256 canonical catalog/manifest pins and raw skill
byte hashes, invalidate on drift and keep personalized views private.
Verify real OAuth grants and exact resource binding before deriving the
trusted authorization context; never treat trace, routing or extension
metadata as a grant. Retain separate resource CSP/model summaries and
bounded-enum telemetry.

## Consequences

An application can combine only required modules and choose persistence
appropriate to its deployment. A memory store cannot promise
cross-replica recovery; SQLite record persistence is not a distributed
job queue; MRTR and cancellation acknowledgments do not promise
exactly-once effect or rollback. Hash equality establishes content
identity relative to a trusted pin, not trust in an unknown author.

See [architecture](../guides/architecture.md),
[application writes](../guides/writes-and-receipts.md) and
[security](../../knowledge/supply-chain-and-auth.md).

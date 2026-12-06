# Design decision matrix

Use this during an architectural comparison, not as a universal threshold.

| Observable need | Start with | Check |
| --- | --- | --- |
| Few predictable operations | Flat typed tools | Correct schemas, bounded results, stable ordering |
| Many descriptors and demonstrated client loading | Client-native tool search | Search/selected descriptor bytes, extra turns, equal permissions |
| Fan-out or large intermediate results | Client-native PTC with strict output schemas, if supported | Backend calls versus model result size, scope and validation |
| Repeated workflow shared by agents | SEP-2640 Skills | Manifest size, lazy loads, approval invalidation, tenant filtering |
| Large optional payload | Resource link or bounded slice | Full retrieval if needed, private TTL, link-follow and expiry |
| User decision missing | MRTR | Exact argument/identity binding and consent |
| Durable work | Tasks | Persistent record, independent worker/recovery, cancellation |
| Human display | MCP Apps | Resource CSP and sandbox; no HTML in model output |
| Optional isolated read/reduction runner | Evaluate CodeAct separately | Independently approved runtime; not the v2 default |

For each module, write what survives replica restart: none, immutable
snapshot, scoped cache, TTL overflow object, signed continuation or
persistent task/application record. An open stream is request-scoped.
Memory stores are process-local; SQLite persistence is not durable
execution scheduling.

Measure whole-context bytes, backend calls/results, model requests and
verified success separately. A synthetic comparison has zero model
tokens; do not promote its cost ranking to a universal client decision.

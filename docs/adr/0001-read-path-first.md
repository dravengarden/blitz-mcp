# ADR 0001: Read path first; writes are a separate track

Status: historical (accepted for v0.1 on 2026-11-30; superseded for v2 by
[ADR 0006](0006-explicit-state-and-integrity.md)).

The earlier profile separated efficient read execution from stronger
transactional/idempotent write semantics. It deliberately did not infer
exactly-once effects from successful program execution. The original
record is preserved on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/blob/release/v0.1/docs/adr/0001-read-path-first.md)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).

In v2 there is no mandated write/receipt wire contract or program runner.
Applications use their own typed MCP tools and preserve domain
authorization, transactions, effect reconciliation and idempotence
explicitly. MRTR and Tasks are separate standard mechanisms for
missing input and durable task state; neither proves once-only effects.
See [application writes and recovery](../guides/writes-and-receipts.md).

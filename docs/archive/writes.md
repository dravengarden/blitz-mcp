# Historical Blitz Writes

The v0.1 staged-write, operation and receipt specification is archived
on [release/v0.1](https://github.com/dravengarden/blitz-mcp/blob/release/v0.1/docs/writes/README.md)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).
It is not a v2 wire contract.

V2 applications register their own typed operations and explicitly
own effect, transaction, authorization, idempotency and recovery
policies. For missing human input use MRTR; for durable task records
use the negotiated Tasks extension. See
[application writes and recovery](../guides/writes-and-receipts.md).
Neither Tasks nor MRTR supplies general exactly-once effects.

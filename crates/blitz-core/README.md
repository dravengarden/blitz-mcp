# blitz-core

Trusted Rust core building blocks for Blitz MCP (`#![forbid(unsafe_code)]`):

- **`ingress`**: strict raw JSON parser (rejects duplicate keys, lone surrogates, invalid UTF-8, deep nesting > 64, `-0`, undeclared numbers, out-of-range `int53`), RFC 8785 canonical JSON (`jcs`), and `sha256:` digests verified against `spec/vectors/encoding/v1.json`.
- **`frame`**: HMAC-SHA256 authenticated frame protocol with direction-separated secrets, monotonic call IDs, contiguous chunk assembly, and single-terminal call state transitions verified against `spec/vectors/frames/v1.json`.
- **`budget`**: per-run call count, per-reply byte limit, and aggregate broker traffic accounting.
- **`writes`**: `OperationId`, `validate_domain`, `operation_fingerprint`, `ReceiptStatus`, `ReceiptRecord`, `ClaimResult`, `ExecuteOutcome`, `ReceiptStore`, and `MemoryReceiptStore`.

Part of [Blitz MCP](https://github.com/dravengarden/blitz-mcp).

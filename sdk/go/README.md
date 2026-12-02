# Blitz MCP Go SDK

Zero-dependency Go SDK (`Go >= 1.22`) for [Blitz MCP](https://github.com/dravengarden/blitz-mcp), verified against the shared cross-language `spec/vectors/` suite.

## Install

```bash
go get github.com/dravengarden/blitz-mcp/sdk/go
```

## Packages

- `github.com/dravengarden/blitz-mcp/sdk/go/ingress` — Strict raw-byte JSON ingress (`Ingest`), RFC 8785 canonical JSON (`JCS`), and `sha256:` digests (`Digest`).
- `github.com/dravengarden/blitz-mcp/sdk/go/frame` — HMAC-SHA256 authenticated frame protocol (`Channel`, `MAC`, `ConstantTimeEq`).
- `github.com/dravengarden/blitz-mcp/sdk/go/writes` — `ParseOperationID`, `ValidateDomain`, `OperationFingerprint`, `MemoryReceiptStore`.
- `github.com/dravengarden/blitz-mcp/sdk/go/client` — Dual-era (`2026-07-28` + `2025-11-25`) `net/http` JSON-RPC client (`Client`).

## License

Apache-2.0

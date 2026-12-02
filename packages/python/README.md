# blitz-mcp (Python)

Zero-dependency Python SDK (`Python >= 3.10`, typed with `py.typed`) for [Blitz MCP](https://github.com/dravengarden/blitz-mcp), verified against the shared cross-language `spec/vectors/` suite.

## Install

```bash
pip install blitz-mcp
```

## Modules

- **`blitz_mcp.ingress`** — Strict raw-byte JSON ingress validator (`ingest`), RFC 8785 canonical JSON (`jcs`), and `sha256:` digests (`digest`).
- **`blitz_mcp.frame`** — HMAC-SHA256 authenticated frame protocol (`Channel`, `mac`, `constant_time_eq`) matching `blitz-core::frame`.
- **`blitz_mcp.writes`** — `parse_operation_id`, `validate_domain`, `operation_fingerprint`, `MemoryReceiptStore`, and receipt status types matching `blitz-core::writes`.
- **`blitz_mcp.client`** — Dual-era (`2026-07-28` + `2025-11-25`) HTTP JSON-RPC client (`BlitzClient`).

## License

Apache-2.0

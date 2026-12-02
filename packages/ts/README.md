# blitz-mcp (TypeScript / Node.js)

Zero-dependency TypeScript/Node.js SDK (`Node >= 20`) for [Blitz MCP](https://github.com/dravengarden/blitz-mcp), verified against the shared cross-language `spec/vectors/` suite.

## Install

```bash
npm install blitz-mcp
```

## Modules

- **`blitz-mcp/ingress`** — Strict raw-byte JSON ingress validator (`ingest`), RFC 8785 canonical JSON (`jcs`), and `sha256:` operation digests (`digest`).
- **`blitz-mcp/frame`** — HMAC-SHA256 authenticated frame protocol (`Channel`, `mac`, `constantTimeEq`) matching `blitz-core::frame`.
- **`blitz-mcp/writes`** — `parseOperationId`, `validateDomain`, `operationFingerprint`, `MemoryReceiptStore`, and receipt status types matching `blitz-core::writes`.
- **`blitz-mcp/client`** — Dual-era (`2026-07-28` + `2025-11-25`) HTTP JSON-RPC client (`BlitzClient`) supporting `status`, `read`, `help`, `execute`, `receipt`, `listTools`, and `readResource`.

## Quickstart

```ts
import { BlitzClient } from "blitz-mcp";

const client = new BlitzClient({
  endpoint: "https://api.example.com/mcp/blitz",
  headers: { Authorization: `Bearer ${process.env.TOKEN}` },
});

const status = await client.status();
const res = await client.read("return await api.orders.list({ limit: 5 });");
```

## License

Apache-2.0

# blitz-commerce-demo

Runnable Blitz MCP demo server over a synthetic tenant-scoped SQLite commerce dataset.

Demonstrates:
- Loading `examples/commerce/manifest.json`
- Implementing a tenant-scoped `Handler` with SQLite progress-handler deadline interruption, cursor paging, and row accounting
- Serving `status` and `read` over `rmcp` stdio in both MCP `2026-07-28` and `2025-11-25`

```bash
nix develop -c cargo run --bin blitz-commerce-demo
```

Part of [Blitz MCP](https://github.com/dravengarden/blitz-mcp).

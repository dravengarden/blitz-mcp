# blitz-mcp

Top-level Rust facade crate for **Blitz MCP**, re-exporting all toolkit layers from a single dependency:

- `blitz_mcp::core` → [`blitz-core`](https://crates.io/crates/blitz-core)
- `blitz_mcp::manifest` → [`blitz-manifest`](https://crates.io/crates/blitz-manifest)
- `blitz_mcp::sandbox` → [`blitz-sandbox`](https://crates.io/crates/blitz-sandbox)
- `blitz_mcp::server` → [`blitz-server`](https://crates.io/crates/blitz-server)

```toml
[dependencies]
blitz-mcp = "0.1"
# For custom HTTP/stdio transports without rmcp:
# blitz-mcp = { version = "0.1", default-features = false }
```

See the [Blitz MCP documentation](https://github.com/dravengarden/blitz-mcp) for quickstart guides, sandbox architecture, and write/receipt safety contracts.

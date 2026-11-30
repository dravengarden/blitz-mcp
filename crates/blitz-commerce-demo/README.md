# blitz-commerce-demo

A runnable Blitz MCP server over the synthetic commerce fixture from
`eval/p0/fixture.py`, using `examples/commerce/manifest.json`. Read-only and
scoped to one tenant (default `A`). It is a demo adapter: the SQLite
connection is read-only, every query binds the tenant, and a progress
handler stops queries at the call deadline; it is not a gated ReadScope
adapter.

The sandbox runs in **development mode** (seccomp is not implemented yet).

```bash
nix develop
python3 eval/p0/fixture.py /tmp/commerce.sqlite
cargo build -p blitz-commerce-demo -p blitz-sandbox
python3 eval/p0/mcp_smoke.py target/debug/blitz-commerce-demo   # both eras
```

Connect a client over stdio, for example in Claude Code's `.mcp.json` or
Codex's `config.toml`, run from inside `nix develop` so workerd, bwrap and
esbuild are on `PATH`:

```json
{
  "mcpServers": {
    "commerce": {
      "command": "/path/to/target/debug/blitz-commerce-demo",
      "args": ["--fixture", "/tmp/commerce.sqlite", "--manifest", "/path/to/examples/commerce/manifest.json"]
    }
  }
}
```

Requirements: Linux with cgroup v2 delegation for the user systemd instance
(`systemd-run --user --scope -p Delegate=yes`) and `XDG_RUNTIME_DIR` set.

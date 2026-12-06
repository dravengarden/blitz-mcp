# Blitz MCP Go

Composable adapters for the official Go MCP SDK v1.9.0, targeting stateless
2026-07-28. Use `protocol.NewServer` and `client.New` to create endpoints;
register typed tools with `protocol.AddTool`. The upstream SDK provides
transport, discovery, resource routing and core protocol codecs.

The independent packages provide skill manifest loading and verification,
bounded filesystem reads, catalog ordering, signed continuation claims,
cooperative task storage, trace propagation and app resource helpers.
Experimental capability selection is available only through
`experimental/v20270330`.

Run the synthetic echo server with `go run ./cmd/blitz-interop`.

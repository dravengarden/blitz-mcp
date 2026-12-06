# Blitz MCP Go

Composable adapters for the official Go MCP SDK **v1.9.0**, targeting
stateless MCP **2026-07-28** (Go 1.25+). No legacy compatibility handshake is
implemented by this library. The underlying SDK handles discovery, JSON-RPC,
transports, native URI-template dispatch, caching and subscription streams.

## Composition

- `protocol.NewServerWithOptions` configures a stable server and rejects
  legacy initialization. `protocol.AddTool` registers typed handlers.
- `skills.FSProvider` works with `fs.FS`, including `embed.FS`. Compose
  sources with `skills.Catalog` and caller-dependent authorization functions.
  Use `skills.RegisterWithTTL` and optionally `skills.RegisterDirectory`.
  Clients must verify raw bytes with `client.ReadVerified`; the
  `client.Approvals` store invalidates approval on manifest/origin drift.
- `resources.RegisterFS`, `ResourceTemplate[P]` and `RegisterOverflow`
  provide bounded resource retrieval and TTL overflow links. Supply the
  complete authorization context as the principal, and use one SDK client
  connection per authorization context. The SDK handles `subscriptions/listen`
  through its `Subscribe` and notification APIs; configure the authorization
  callbacks in `mcp.ServerOptions`. `resources.Cache[T]` is available for
  application-owned caches.
- `discovery.Mount`, `BudgetMiddleware` and `Routing` provide discovery
  documents, schema budgets and header validation. For extension headers use
  `discovery.MirrorTransport` on the client.
- `mrtr.Codec` (HMAC) and `mrtr.AEADCodec` (AES-GCM) protect continuation
  claims. Bind tokens to the trusted application principal and the original
  method/tool. `mrtr.Form` and `mrtr.URL` return native SDK input requests.
  Client automatic MRTR is opt-out; `mrtr.Call` supports manual callbacks.
- `tasks.Memory[T]` and `tasks.OpenSQLite[T]` implement atomic task stores.
  `tasks.Register` installs get/update/cancel; `tasks.Create` persists before
  returning the alternate result through `CreationMiddleware`. Cancellation
  is cooperative. SDK v1.9 supports custom RPCs, but its native CallToolResult
  does not decode task-specific fields: the creation adapter additionally
  supplies the task ID in extension metadata. Use `client.HTTPTransport`
  or `tasks.PreserveTaskResults` for stdio/in-memory to preserve the standard
  task fields from other implementations, then `client.CreatedTask`.
- `observability.Receiving`, `Middleware` and `OTel` handle trace propagation
  and enum-only telemetry; exporter configuration is left to the caller.
- `ui.Bind`, `Register` and `Summary` keep HTML and compact model output
  separate and validate CSP origins.
- `experimental/v20270330` provides opt-in draft schemas, planning,
  interceptors, event polling and stream notification helpers, variant
  selection, CIMD and revision-conditional filesystem operations. The SDK's
  native transport negotiates the released version; the draft helpers are
  provisional projections, not a claim that SDK v1.9 implements the draft
  protocol revision. No stable library package imports the preview package.

## Interop CLI

```sh
go run ./cmd/blitz-interop -mode=server -transport=http -addr=127.0.0.1:8080
go run ./cmd/blitz-interop -mode=client -transport=http -method=tools/list
go run ./cmd/blitz-interop -mode=client -transport=stdio -method=skills/list
go run ./cmd/blitz-interop -mode=client -transport=stdio -method=tools/call -tool=confirm
go run ./cmd/blitz-interop -mode=client -transport=stdio -preview -method=events/list
```

The example is synthetic and unauthenticated; do not expose it on an untrusted
network. The default server transport is stdio, and the default HTTP address
is loopback. Supply JSON RPC parameters with `-params` and resource or skill
URI/task ID with `-uri`. Preview is disabled unless `-preview` is set.

## Verification

The Go runner loads the shared vector corpus, asserts all eight non-security
suites (including embedded schema checks), and verifies all nine canonical
suite digests. Tests also exercise live HTTP/in-memory tool calls, skills,
overflow, MRTR, tasks, SQLite persistence, cache isolation and subscriptions.

```sh
nix develop ../.. --no-update-lock-file -c bash -eu -o pipefail -c 'gofmt -l . | (! grep .) && go mod verify && go vet ./... && go test -race -v ./... && golangci-lint run'
```

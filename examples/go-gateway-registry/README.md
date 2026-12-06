# Inventory gateway (Go)

A standalone Go module using the repository's SDK through a local `replace`
directive. The gateway has a stable stateless Streamable HTTP endpoint, an
embedded Skills catalog, a mutable synthetic stock resource, and a bounded
admission policy. It uses the official SDK's modern subscriptions machinery.

## Run locally

From the repository root:

```sh
nix develop --no-update-lock-file -c bash -eu -o pipefail -c '
  cd examples/go-gateway-registry
  export GOFLAGS=-mod=readonly
  go mod download
  go mod verify
  test -z "$(gofmt -l .)"
  go build -o gateway .
  go vet ./...
  golangci-lint run
  ./gateway -port 8080
'
```

The process prints its loopback MCP endpoint (`-port 0` chooses a free port).
The embedded Registry manifest is served at `/server.json` and the validated
SEP-2127 card at `/mcp/server-card`.

Run the real HTTP handler and client under the race detector:

```sh
nix develop --no-update-lock-file -c examples/go-gateway-registry/smoke.sh
```

## Routing and admission

`discovery.Routing` validates `Mcp-Method`, the applicable `Mcp-Name`, and
version mirrors against the JSON-RPC request before the dispatcher chooses a
lane. The incoming body is limited to 64 KiB. The downstream SDK enforces
the stable envelope. The route is a finite policy selector, not a client
identity or authorization mechanism.

| Validated route | Lane | Default budget (rate/sec, burst) |
| --- | --- | --- |
| `server/discover`, `tools/list`, Skills methods and `skill://` reads | catalog | 20, 40 |
| Ordinary resource reads and other core calls | read | 20, 40 |
| `tools/call` with `Mcp-Name: refresh_stock` | refresh | 1, 2 |
| `subscriptions/listen` | stream | 4, 8 |

All lanes share the same service catalog; each wraps the handler with its
own token bucket. A denied budget yields HTTP 429 and `Retry-After`, without
dispatching the call. An optional diagnostic response header
`X-Example-Lane` contains only the fixed lane name. Streams have a separate
eight-connection limit and a two-minute lifetime. No arbitrary caller-
supplied keys are retained in rate-limit state.

## Live client flow

1. Negotiate Skills and use the public client helpers to list, get, and
   verify `skill://gateway/stock-watch/SKILL.md` and its reference.
   `skills.FSProvider` reads the embedded `fs.FS` snapshot; nothing is loaded
   from a path supplied by a client.
2. Read `mem://gateway/inventory`, a JSON resource with the current revision
   and synthetic stock quantity. Its TTL is zero.
3. Subscribe to that exact resource. With the Go SDK pinned to the released
   version, `ClientSession.Subscribe` opens a `subscriptions/listen` POST
   stream, **not** the removed legacy subscribe RPC. Observe its
   `notifications/subscriptions/acknowledged` notification first.
4. In the sample only, call `refresh_stock` to advance the revision. The
   server commits the new value, then calls `Server.ResourceUpdated`.
   The SDK delivers the update only to matching listeners and stamps
   `_meta["io.modelcontextprotocol/subscriptionId"]`. Compare it with the
   acknowledgment ID, re-read the resource, and unsubscribe/close.
5. The smoke test uses a one-token refresh bucket to prove that a second
   update is rate-limited while reads and skill discovery still succeed.
   It also checks that an inconsistent routing mirror is refused before
   modifying the resource or consuming the refresh budget.

The source is public synthetic data and the executable binds only to
loopback. For a production multi-tenant gateway, add authenticated policy
and per-tenant admission limits behind the same validated routing boundary.
Keep notification delivery bounded, and reconnect explicitly after loss;
these streams do not require persistent MCP sessions.

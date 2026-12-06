# Quickstart: stateless Blitz MCP v2

Build from a v2 checkout using the official SDK adapters. No model account or
cloud credential is needed for any of the local commands below. The examples
are authored synthetic services; their unauthenticated local hosts must
remain on loopback. For real services, configure trusted authorization and
deployment policy before exposure.

## 1. Prepare the pinned toolchain

At the repository root, use Nix with flakes enabled:

```sh
nix develop --no-update-lock-file
python3 tools/check_knowledge.py
python3 tools/check_conformance.py --skills-dir skills/
```

The checked-in flake and lockfiles select Node 24 (`tsgo`, Oxlint/Oxfmt),
Rust 1.99.1, Go 1.25+, Python 3.12 (uv, Ruff, basedpyright) and local
schema/checker dependencies. The Nix shell prevents Go and uv from
silently downloading a different toolchain. If dependencies have not
been cached, locked builds may need package/flake downloads; the smoke
*traffic* itself is local. Do not update lockfiles to make a smoke pass.

This guide uses the source packages; v2 publication and module tags
have their own [release gate](packaging-and-releases.md). Do not install
an unpinned registry package that might be the historical v0.1 API.

## 2. Choose an end-to-end example

Run one of these commands from the root (inside or outside the shell):

```sh
nix develop --no-update-lock-file -c examples/ts-edge-skills-resources/smoke.sh
nix develop --no-update-lock-file -c examples/rust-ops-mrtr-tasks/smoke.sh
nix develop --no-update-lock-file -c examples/go-gateway-registry/smoke.sh
nix develop --no-update-lock-file -c examples/python-apps-a2a/smoke.sh
```

Each is a standalone local server and a real client round trip: not a mocked
LLM evaluation. Commands build the pinned dependencies, run the language
checks for the example and own the lifetime of the local host. The Rust
smoke uses a temporary SQLite database. The Python smoke runs released and
separately opted-in preview processes. The
[reference integrations index](../../examples/README.md) gives full details.

All four examples can be verified together:

```sh
nix develop --no-update-lock-file -c bash examples/verify.sh
```

## 3. Integrate with your own SDK

The server exposes application-specific tools; register typed handlers
with the official SDK and compose Blitz policies around them. Start
with one pure read returning a small typed result, then add modules.
Clients use live `server/discover` and the pinned stateless envelope.
Optional extensions must be negotiated; an unknown peer version is an
unsupported peer, not a prompt to switch to legacy initialization.

### TypeScript

Install and build the local package from the root:

```sh
(cd packages/ts && nix develop ../.. --no-update-lock-file -c bash -eu -c 'npm ci && npm run build')
```

Use Node 24+, the ESM `blitz-mcp` package and its pinned SDK 2.4.0 / Zod
4.6.7. A small Fetch handler follows the same pattern as the SDK guide:

```ts
import { z } from "zod";
import {
  createServer,
  createHttpHandler,
  inputSchema,
  outputSchema,
  registerTypedTool,
} from "blitz-mcp";
import { installOrderedToolCatalog } from "blitz-mcp/discovery";

const handler = createHttpHandler(() => {
  const server = createServer({ name: "example.test/notes", version: "2.0.0" });
  const echo = registerTypedTool(
    server,
    "echo",
    {
      inputSchema: inputSchema({ message: z.string() }),
      outputSchema: outputSchema(z.object({ message: z.string() })),
    },
    ({ message }) => ({ message }),
  );
  installOrderedToolCatalog(server, [{ name: "echo", registration: echo }], 4096);
  return server;
});

// Mount handler.fetch on a chosen Fetch-compatible host.
// Call handler.close() when the host is stopped.
```

The factory constructs an SDK server per request. Retain immutable Skills
snapshots and any application stores outside the factory if they need to
outlive a request. The [TypeScript SDK README](../../packages/ts/README.md)
shows `connectHttp`, subpath APIs and verified Skills/overflow/task client
adapters; the [edge example](../../examples/ts-edge-skills-resources/README.md)
has a complete Node adapter and Worker build.

### Rust

Build the local facade and interop helper:

```sh
nix develop --no-update-lock-file -c cargo build -p blitz-mcp --example blitz-interop --locked
```

In an application use the corresponding independent crates or the facade
with only the needed features. Start with an ordinary rmcp
`ServerHandler` for your application; compose `protocol::Stable` and
the SDK's stateless HTTP transport, or `protocol::serve_stateless` for
bytes/stdio. Use `client::Client::connect` with a chosen rmcp transport.
For read-heavy reports, wrap a typed tool service with the
`resources::OverflowLayer`; the application mounts its store's URI reader.
The [Rust SDK README](../../crates/blitz-mcp/README.md) shows feature
selection and local method-oriented interop commands.
The [operations example](../../examples/rust-ops-mrtr-tasks/README.md)
implements a full handler, embedded Skills, continuation and task
store with Tower.

### Go

Run the local library's synthetic stdio client (self-spawning helper):

```sh
(cd sdk/go && nix develop ../.. --no-update-lock-file -c go run ./cmd/blitz-interop -mode=client -transport=stdio -method=skills/list)
```

Use `github.com/dravengarden/blitz-mcp/sdk/go` from this source
(e.g. a local module replacement as in the gateway example).
The official Go SDK is pinned at v1.9.0. Use
`protocol.NewServerWithOptions`, `protocol.AddTool` for generic typed
handlers, and the official SDK's strict stateless HTTP/stdio lifecycle.
Configure `discovery.Routing` before admission/dispatch; retain actual
authorization in trusted middleware. `skills.FSProvider` accepts
`fs.FS` including `embed.FS`; the SDK's subscription APIs provide
the modern stream. The [Go SDK README](../../sdk/go/README.md) and
[gateway sample](../../examples/go-gateway-registry/README.md) give
complete registration/client code.

### Python

Resolve the local Python 3.12+ package's exact locked environment:

```sh
(cd packages/python && nix develop ../.. --no-update-lock-file -c uv sync --locked --all-groups)
```

For an in-process example, the documented public async APIs work without
an HTTP listener:

```python
import anyio
from blitz_mcp import Client, Server
from blitz_mcp.protocol import JsonObject, RequestContext, Tool, ToolCall, tool_result

server = Server("sample-notes")


async def echo(ctx: RequestContext, call: ToolCall) -> JsonObject:
    return tool_result(structured_content={"echo": call.arguments["text"]})


server.add_tool(
    Tool(
        name="echo",
        input_schema={
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"],
        },
    ),
    echo,
)


async def main() -> None:
    async with Client(server) as client:
        result = await client.call_tool("echo", {"text": "Sample"})
        print(result["structuredContent"])


anyio.run(main)
```

Run in the locked uv environment at `packages/python`. Use
`server.http_app()` for ASGI or `server.serve_stdio()` for strict stdio
in a suitable host. The
[Python SDK README](../../packages/python/README.md) shows async
providers, client options, Apps/Tasks and authorization integration
points. The [Apps/A2A sample](../../examples/python-apps-a2a/README.md)
demonstrates separate human/model paths and an independent synthetic
peer handoff.

## 4. Understand the first exchange

The pinned SDK handles JSON-RPC framing. For the released profile,
the first discovery request and subsequent calls use per-request
`params._meta["io.modelcontextprotocol/protocolVersion"] =
"2026-07-28"` and
`params._meta["io.modelcontextprotocol/clientCapabilities"]` (explicit
object, even when empty). Use `Mcp-Method`, `Mcp-Protocol-Version` and
applicable `Mcp-Name` mirrors for HTTP. A matching discovery result
allows subsequent list/call/read methods; no `initialize`, session ID,
legacy HTTP+SSE or fallback. Normal results use
`resultType: "complete"`; inspect the discriminator before reading
structured output. See the worked
[discovery exchange](../../knowledge/stateless-architecture.md#11-the-change-in-the-conversation).

Add Skills, large optional resources, subscriptions, MRTR, Tasks, security,
observability and Apps independently. The
[architecture guide](architecture.md) maps those modules across all four
languages. The [Skills guide](../skills.md) shows how to serve this
repository's collection.

## 5. Verify before release

Run the target language README's strict native checks and the shared
`tools/check_conformance.py` and `tools/check_knowledge.py`. For
cross-language work use `tools/run_interop_matrix.py` in the pinned
environment. Read its [coverage notes](../../tools/README.md); an
unsupported pair or extension field is not a passing test.

Default APIs never enable 2027-03-30 preview. If evaluating a draft,
use its separate entrypoint and explicit opt-in, check peer support,
and repeat the default release checks with preview disabled. See
[Chapter 8](../../knowledge/frontier-2027-03-30.md).

For production, supply actual host auth/signature/replay hooks,
least-privilege operation authorization, scoped stores and caches,
resource limits, UI sandbox/consent and durable job policy as applicable.
The historical CodeAct guides live on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1/docs)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).
Do not mix them with this quickstart.

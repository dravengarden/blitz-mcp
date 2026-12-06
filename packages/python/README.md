# blitz-mcp (Python)

Blitz MCP v2 is an async-first, typed **Server + Client** extension library for
the released **MCP 2026-07-28** stateless protocol. It layers directly on the
official Python SDK (`mcp==2.3.0`), Pydantic v2, and AnyIO. It does not fork
the SDK, impose application-specific tool names, perform an initialization
handshake, or fall back to session-based MCP. The historical v0.1 library
remains on the release branch.

## Install and develop

Python 3.12+ is required. All distribution and development dependencies are
exactly pinned. The repository's Nix shell pins Python, uv, Ruff, and
basedpyright (including the typechecker's Node toolchain).

```sh
# From packages/python:
nix develop ../.. --no-update-lock-file -c uv sync --locked --all-groups
```

The package ships `py.typed`, strict Pydantic models, nominal URI/digest/ID
types, and small asynchronous Protocol interfaces. Application JSON is typed
as `JsonValue`/`JsonObject`; the SDK's dynamically typed boundary is validated
before it enters the library's modules.

## Quick start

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
    # SDK direct in-memory transport, no sockets or model calls.
    async with Client(server) as client:
        result = await client.call_tool("echo", {"text": "Sample"})
        print(result["structuredContent"])


anyio.run(main)
```

For HTTP, pass `server.http_app()` to an ASGI server such as Uvicorn. For
stdio, await `server.serve_stdio()`. The HTTP entry accepts only 2026-07-28
POST requests, with routing headers; it does not expose a session GET stream.
The SDK provides the standard JSON-RPC, request validation, transport, and
subscription machinery. `server.sdk` and `client.sdk` expose the underlying
objects for composition with SDK-native handlers. Do not use their historical
handshake/compatibility entrypoints when serving this profile.

Use `Client("https://example.test/mcp", ...)` for HTTP, or
`Client(mcp.StdioServerParameters(...), ...)` for a child process.
`Client` always discovers the peer using the modern envelope and adopts only
the exact released version, before making application calls.

## Composable services

| Module | Main APIs |
| --- | --- |
| `protocol` | `SkillUri`, `ResourceUri`, `Sha256Digest`, `ContinuationToken`, `TaskId`, `SubscriptionId`, `Tool`, `ToolCall`, `CachePolicy`, `canonical_bytes` / `json_digest` |
| `skills` | `DirectorySkillProvider`, `MemorySkillProvider`, `DynamicSkillProvider`, `EntryProvider`, `SkillCatalog`, `SkillClient`, `ApprovalStore` |
| `resources` | `ResourceRouter`, `ResourceContent`, `TemplateDescriptor`, `OverflowMiddleware`, `MemoryOverflowStore`, `ResponseCache`, `Subscriptions` |
| `discovery` | `ServerCard`, `AiCatalog`, `RegistryServer`, `order_tools`, `routing_headers`, `check_headers` |
| `mrtr` | `ContinuationCodec`, `form`, `url_input`, `input_required`, `validate_responses`, `MrtrClient` |
| `tasks` | `TaskManager`, `TaskStore`, `MemoryTaskStore`, `SQLiteTaskStore`, `TaskClient`, `task_created` |
| `observability` | `trace_context`, `extract_context`, `inject_context`, `redact`, `Telemetry` |
| `ui` | `App`, `Csp`, `bind_tool`, `html_resource`, `summary_result` |

Mount services only when needed. For example:

```python
from blitz_mcp import Server
from blitz_mcp.resources import MemoryOverflowStore, OverflowMiddleware, Subscriptions
from blitz_mcp.skills import MemorySkillProvider, SkillCatalog
from blitz_mcp.tasks import MemoryTaskStore, TaskManager

source = MemorySkillProvider.from_files(
    "sample",
    {"SKILL.md": b"---\nname: sample\ndescription: Sample notes\n---\n# Sample\n"},
)
server = Server(
    "sample",
    skills=SkillCatalog([source]),
    overflow=OverflowMiddleware(MemoryOverflowStore(), threshold_bytes=1024),
    subscriptions=Subscriptions(),
    tasks=TaskManager(MemoryTaskStore()),
)
```

Enable the matching extensions explicitly with
`Client(server, skills=True, tasks=True, apps=True, ...)`. The client exposes
`client.skills`, `client.tasks`, `client.read_resource`, `client.read_link`,
`client.listen`, and a one-round `client.rpc(method, params)`. Server methods
are negotiated on every request. Normal tool registration is independent of
extensions; `Server.add_tool(..., extension=...)` can limit a tool to peers
that advertised the extension.

### Skills and resources

Directory providers snapshot a trusted collection off the event loop. They
reject symbolic links, non-regular files, ambiguous relative paths, duplicate
YAML keys, and name/directory mismatches. Static manifests cover exact raw bytes
(including nested skills and CRLF), sorted by URI, with limits of 512 files and
16 MiB per skill. Dynamic entries carry the explicit `"dynamic"` marker;
content-bound approval is unavailable for them.

A client can load `skill = await client.skills.get(SkillUri(...))` and
`await client.skills.read_verified(skill, skill.uri)` only when the fetched
bytes match the advertised manifest and entrypoint frontmatter. Its
`ApprovalStore` binds approval to the origin, authorization scope, and entire
manifest digest, invalidating changed/missing entries; a callback can notify
the application's approval UI. The library never executes a skill.

Static resources and template handlers are registered with `ResourceRouter`.
Template resolution uses the official SDK's bounded inverse RFC 6570 matcher
(levels 1–3 and its supported level-4 path-explode forms); ambiguous or
unsupported templates are refused. A route includes a URI root and a
decoded-byte budget. Resource links are fetched only on demand. Oversized
normal tool results become a standard `resource_link` and a compact byte-count
summary; the full result's JSON is stored under a short-lived, private URI.
An application may replace `OverflowStore` with its own distributed TTL store.

`ResponseCache` uses receipt time, the server origin, method/params, and
authorization-scope isolation. Public sharing across authorization scopes is
an explicit cache configuration. Private cache entries never cross scopes.
An omitted client scope gets a unique local partition; supply the complete
trusted authorization context (not just a username) to intentionally reuse
private entries. Metadata and MRTR requests bypass the cache. Subscriptions
honor only the requested/supported filter intersection; clients invalidate
cache entries on changes or stream loss.

Application identity is never inferred from MCP metadata. Pass a trusted
async `principal` resolver to `Server` for multi-tenant services. Without one,
the server uses a single anonymous scope. Resource/skill visibility,
continuations, tasks, and overflow storage all use that resolved scope.
The authentication/lockfile-pinning layer is independent of these hooks.

### MRTR, tasks, and Apps

`ContinuationCodec` authenticates expiry, principal, RPC method, and tool name
with HMAC-SHA256. Provision a shared 32-byte-or-longer key for multiple
replicas; tokens are authenticated, not encrypted. Do not include secrets in
principal identifiers, and implement any required replay/idempotence policy
in the application. The client drives MRTR only with an explicit async
`input_handler`; URL mode returns a request to the application, never an
automatic browser visit.

`TaskManager.create` records the task before returning its flat
`resultType: "task"`. The store owns atomic transitions. Workers can request
input, complete, fail, or acknowledge cancellation. `tasks/cancel` requests
cooperative cancellation; completion can win the race, and terminal states
are immutable. Use `SQLiteTaskStore(Path(...))` for durable local persistence.
`client.tasks.wait` polls until input is needed or the task is terminal.

`App.create` creates a tool binding and `ui://` HTML resource with explicit
HTTPS-origin CSP metadata. Its model-facing summary is independently byte
bounded. The host is responsible for the sandbox; the library does not render
HTML in a browser or inline it in model results.

### Discovery and telemetry

Use `server.http_app(card=..., catalog=...)` to mount
`<mcp-url>/server-card` and `/.well-known/ai-catalog.json`.
`RegistryServer` emits/validates the modern Registry `server.json` projection.
Tools are listed in lexicographic name order with a configurable canonical
application-schema byte budget. The HTTP boundary verifies Mcp-Method,
Mcp-Protocol-Version, and Mcp-Name, including the extension methods.

Blitz's `Telemetry` emits only the repository's bounded enum profile to
OpenTelemetry and propagates the W3C context separately in `_meta`. It never
records arguments, resource URIs, content, baggage, arbitrary names or
exception text as attributes. The base SDK's server span middleware is
replaced. The SDK also has its own transport instrumentation; for a strictly
bounded exporter, use the supplied tracer/meter on `Telemetry` and keep
upstream SDK transport instrumentation out of that exporter (instrumentation
scope `mcp-python-sdk`). No exporter or global OTel configuration is installed.

## Explicit 2027-03-30 preview

The draft policies and models live only in
`blitz_mcp.experimental.v2027_03_30`. The default import graph does not load
them or advertise draft capabilities. Importing the package itself is not
enough: construct `PreviewServer(..., preview=True, ...)` and
`PreviewClient(..., preview=True, ...)` with matching extensions.

The subpackage contains draft-03 CIMD document/fetch validation, the five
restored-`_meta` input/result models, metadata-first file upload planning
(`upload_required`), interceptor descriptors and async chains, event
polling/streams, variant catalogs, and revision-conditional virtual resources.
No live uploads, OAuth flows, or filesystem writes outside the virtual resource
store are implicit.

The draft contracts are **projections**, not a finalized future SDK wire
release. The pinned upstream SDK speaks 2026-07-28; the opt-in preview
interop adapters use that released transport envelope with explicitly
negotiated draft capabilities, while the draft policy gate and models expose
the 2027-03-30 shapes for conformance. No compatibility handshake or
experimental import is introduced into the stable path.

## Cross-language interop

Run the synthetic server or a client. The CLI accepts both double-dash and
Go-style single-dash long flags. The default stdio client launches another
copy of this module; `--command` plus repeatable `--command-arg` options allow
another stdio executable.

```sh
uv run --locked python -m blitz_mcp.interop --mode server --transport http --addr 127.0.0.1:8080
uv run --locked python -m blitz_mcp.interop --mode client --transport http --endpoint http://127.0.0.1:8080/mcp --tool echo --text hello
uv run --locked python -m blitz_mcp.interop --mode client --transport stdio --method skills/list
```

The demo has `echo`, `overflow`, `confirm` (synthetic MRTR), `start_task`,
and `app` tools; `skill://demo/SKILL.md`, `mem://samples/notes.txt`, and
`ui://samples/report.html` resources; discovery and subscriptions. Pass
`--preview` to both sides to opt into the draft adapters.
`--method` and `--params '<JSON object>'` send ordinary MCP requests;
`--raw` leaves intermediate MRTR results unresolved. The demo has no live
credentials, external identity flows, paid endpoints, or model calls.

## Verification

From `packages/python`:

```sh
nix develop ../.. --no-update-lock-file -c bash -eu -o pipefail -c '
  uv sync --locked --all-groups &&
  uv run --locked ruff check . &&
  uv run --locked ruff format --check . &&
  uv run --locked basedpyright &&
  uv run --locked pytest -v
'
```

The tests execute all 202 vectors in the eight non-security suites in
`../../conformance/` and assert every supplementary named schema check.
They independently verify all nine locked canonical suite digests using the
package's `blitz-conformance-json-v1` encoder. Behavior assertions call the
same public modules used by the runtime, rather than the reference checker.
Additional tests exercise live TCP HTTP, SDK in-memory and stdio clients,
SQLite persistence and cancellation races, nested directory skills, tamper
and scope refusals, and exporter-level telemetry redaction. Preview tests
verify isolation and explicit negotiation.

## License

Apache-2.0

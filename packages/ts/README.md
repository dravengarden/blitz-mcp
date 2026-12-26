# blitz-mcp — TypeScript

Give agents a large API through one small MCP tool with [CodeAct](#codeact), and
compose it with server and client modules for **stateless MCP 2026-07-28**.
Blitz uses the official MCP Server and Client SDKs (both pinned to 2.4.0) and
Zod v4. It does not define a mandatory application tool surface, perform a
compatibility handshake, create MCP sessions, or fork the SDK. Node.js 24+
is supported. All modules are side-effect-free ESM with TypeScript declarations.

## Build and verify

From `packages/ts`, use the repository's pinned development environment:

```sh
nix develop ../.. --no-update-lock-file -c bash -eu -o pipefail -c '
  npm ci
  npm run build
  tsgo --noEmit
  oxlint
  oxfmt --check
  npm test
  npm pack --dry-run
'
```

`npm test` also builds the package; the conformance tests consume the shared
`../../conformance/*/vectors.json` and local JSON Schema contracts from
`../../spec/`. No model calls, external endpoints, or credentials are needed.

## Basic composition

```ts
import { z } from "zod";
import {
  createServer,
  createHttpHandler,
  inputSchema,
  outputSchema,
  registerTypedTool,
} from "blitz-mcp";
import { connectHttp } from "blitz-mcp/client";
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

// Mount handler.fetch in a Fetch-compatible HTTP host.
// The factory constructs a new SDK server for each request.

const client = await connectHttp(new URL("https://example.test/mcp"), {
  name: "example.test/client",
  version: "2.0.0",
});
try {
  const result = await client.callTool({
    name: "echo",
    arguments: { message: "Hello MCP" },
  });
  if (!result.isError) {
    const output = z.object({ message: z.string() }).parse(result.structuredContent);
    void output.message;
  }
} finally {
  await client.close();
  await handler.close();
}
```

The returned objects are ordinary official SDK instances; use SDK features
directly where no Blitz helper is necessary. For other transports, use
`createClient` with `connectClient` (both enforce the pinned discovery flow)
and the SDK's strict serving entry, e.g. `serveStdio(factory, { legacy: "reject" })`.
For pre-discovery, `connectClient` accepts a fresh `priorDiscovery` snapshot
from the same origin and authorization context. Server Card metadata alone is
not proof of runtime capabilities.

## Modules

| Import                              | Purpose                                                                                                                                    |
| ----------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| `blitz-mcp`                         | Modern server and client factories, nominal IDs, deterministic JSON, Zod tool helpers                                                      |
| `blitz-mcp/skills`                  | SEP-2640 YAML and raw-byte manifests, memory/directory/embedded and custom providers, filtering, directory listings, verified lazy loading |
| `blitz-mcp/resources`               | Static and RFC 6570 template resources, path and byte guards, overflow middleware/store, cache policy and subscriptions                    |
| `blitz-mcp/discovery`               | Discovery negotiation, Server Cards, AI Catalog and Registry documents, ordered tool catalog and routing headers                           |
| `blitz-mcp/mrtr`                    | Form/URL MRTR elicitation and signed, typed continuations                                                                                  |
| `blitz-mcp/tasks`                   | SEP-2663 task creation, get/update/cancel, Memory and SQLite stores, task-aware client and polling                                         |
| `blitz-mcp/observability`           | Trace context propagation and bounded MCP/GenAI telemetry sinks                                                                            |
| `blitz-mcp/ui`                      | MCP Apps resource registration, explicit CSP and separate model summaries                                                                  |
| `blitz-mcp/security`                | OAuth 2.1 resource server middleware, DPoP/CIMD/token-exchange checks, lockfile pinning and a static metadata/schema auditor               |
| `blitz-mcp/client`                  | Pinned SDK client, discovery, cache-aware SDK requests, lazy resource links and subscription consumption                                   |
| `blitz-mcp/codeact`                 | CodeAct over MCP: one tool with a typed read-only SDK, on-demand declarations, overflow, a default runner and a bwrap sandbox              |
| `blitz-mcp/codeact/core`            | The same engine without the MCP SDK, storage or a runner, for hosts that supply their own                                                  |
| `blitz-mcp/codeact/portable`        | The engine for any JavaScript host, such as Cloudflare Workers: no Node parser or threads, JavaScript programs only                        |
| `blitz-mcp/codeact/quickjs`         | Runs programs in QuickJS compiled to WebAssembly. Needs the optional peer `quickjs-wasi`                                                   |
| `blitz-mcp/stdio`                   | Strict stdio server and client for local use                                                                                               |
| `blitz-mcp/broker`                  | **Opt-in.** Content-addressed static discovery, operator read/write classification, scoped visibility and idle process reaping             |
| `blitz-mcp/experimental/2027-03-30` | **Explicitly opted-in draft projections**, not a released protocol implementation                                                          |

### Resources and subscriptions

```ts
import { resourceUri } from "blitz-mcp";
import { UriTemplate, registerTemplateResource } from "blitz-mcp/resources";

const template = new UriTemplate("mem://samples/reports/{file}{?start,limit}");
const uri = template.expand({ file: "notes.txt", start: 1, limit: 2 });
// A typo in these parameter names is a TypeScript error.

registerTemplateResource(
  server,
  "report-page",
  template,
  {
    root: resourceUri("mem://samples/reports"),
    maxBytes: 4096,
    cacheHint: { ttlMs: 1000, cacheScope: "private" },
  },
  (parameters) => ({ text: `Page ${parameters.start} of ${parameters.file}` }),
);
```

Variable names are inferred from literal templates, including expression
operators, comma lists, prefix and explode modifiers. Values may be scalars,
lists or maps. Since RFC 6570 expansion is not uniquely invertible,
`match` uses strict de-substitution, rejects unsafe property names, and
accepts only an exact expansion round-trip. Do not treat template matching
as authorization; apply a trusted root/scheme and authorization policy before
accessing a provider. `readBounded` collects async byte streams under an explicit
byte limit. Plain resources default to zero TTL and private caching.

Place a shared `OverflowStore` outside the HTTP factory. Wrap a tool's
complete-result callback with `overflowMiddleware`, and mount its linked
resource template with `attachOverflowStore`. `MemoryOverflowStore` has
bounded entry and byte capacity and enforces the supplied principal and TTL.
A summary contains a standard `resource_link`; `readLinkedResource` on the
client loads it lazily over the same MCP connection. If an overflow-enabled
tool advertises an output schema, it must also describe the compact summary.

The SDK's `subscriptions/listen` implementation handles acknowledgment,
correlation, cancellation and notification delivery. Set resource/list-change
capabilities when registering notification producers, and publish through
`handler.notify`. For protected resources, pass a `subscriptionPolicy` to
`createHttpHandler` that returns the allowed filter based on the request's
trusted authorization context. Blitz intersects it with the requested filters
before the SDK acknowledges the stream. The client uses `listen` and SDK
notification handlers. A separate `Subscription` class supports custom
streams with the same acknowledgment and ID correlation policy.

### Skills

```ts
import {
  attachSkills,
  loadDirectorySkills,
  SKILLS_EXTENSION,
  VerifiedSkills,
} from "blitz-mcp/skills";

const provider = await loadDirectorySkills("./skills");
// Inside the server factory:
attachSkills(server, { providers: [provider], directoryRead: true });

// The SDK client must declare its extension before connecting:
const client = await connectHttp(
  new URL("https://example.test/mcp"),
  { name: "example.test/client", version: "2.0.0" },
  { capabilities: { extensions: { [SKILLS_EXTENSION]: {} } } },
);
const verified = new VerifiedSkills(client, {
  onInvalidation: (_uri, reason) => {
    // Invalidate host approval for the relevant origin and skill.
    // Do not log instruction contents.
    void reason;
  },
});
const entries = await verified.list();
for (const entry of entries) {
  if (entry.resources !== "dynamic") {
    const file = await verified.read(entry); // SKILL.md, verified before return
    void file.text;
  }
}
```

Providers implement `SkillProvider.list(context)` and
`SkillProvider.read(uri, context)`. Use `MemorySkillProvider` for embedded
bytes, `loadSkillProvider` for an SDK `SkillFiles` adapter, and
`loadDirectorySkills` for trusted local directories. Directory input is
snapshotted; do not point it at a mutable or untrusted mount. Static manifests
include all nested files, reject unsafe paths and duplicate URI identities,
and enforce 512 files / 16 MiB per skill. Custom providers can advertise
`resources: "dynamic"`, but dynamic contents do not inherit approval and
`VerifiedSkills` will not return them as verified. The raw SDK remains
available for explicit dynamic-loading policies.

Filtering is applied per request to lists, get, file contents, and directory
reads; setting a filter forces private cache hints. Overlapping nested
manifests with denied entries are conservatively hidden. The application
supplies the trusted filter and full authorization context. Approval
`approvalValid` compares the manifest, frontmatter and origin; changed
digests, missing files and origin changes invalidate approval.

### MRTR and tasks

`ContinuationCodec` wraps the SDK's HMAC request-state codec. Supply a
shared key of at least 32 bytes, a short TTL, a Zod JSON payload schema and a
trusted principal resolver. Install `codec.verify` as the server's
`requestState.verify` hook. In the tool handler, call
`codec.resume(ctx, "tool-name")` to verify the application binding, or
`codec.mint(ctx, "tool-name", payload)` on the first round. Use
`formRequest` / `urlRequest` with `requireInput` to require another round.
Validate an accepted form using `acceptedContent` and the same schema.
Tokens are signed, **not encrypted**; do not embed sensitive payloads.
MRTR is stateless, not an exactly-once execution mechanism. A side-effecting
application must independently enforce its business policy on retries.

On the host, explicitly choose supported elicitation modes with
`registerElicitation` and supply the host's own decision handler. The SDK
bounds and drives MRTR; Blitz never makes an approval decision by default.

Tasks are server-directed. Give `TaskManager` a shared `MemoryTaskStore`
(process lifetime) or `await SqliteTaskStore.open(path)` (persistent), then
install `attachTasks(server, manager, principalResolver)` in each factory.
A tool may return `startTask(manager, ctx, principalResolver, options)`
only for a request carrying the negotiated Tasks extension. It returns the
flat `resultType: "task"` after the store accepts creation. Schedule work
through the application's own worker; workers use manager methods
`requestInput`, `complete`, `fail` and `acknowledgeCancellation`. Cancellation
requests are cooperative, and compare-and-swap store updates cannot resurrect
terminal tasks. Task TTL, ownership checks and the input-response key/schema
checks run before updates.

SDK 2.4.0's client codec understands `complete` and `input_required` but
does not decode the Tasks extension's `task` result discriminator.
`TaskClient.connect(info, transport)` uses an opt-in adapter over the
official transport to receive this one extended tool-call result. The
standard `tasks/get`, `tasks/update` and `tasks/cancel` methods use the
SDK's custom request-schema API; no non-standard wire methods or SDK internals
are used. The three possible `TaskClient.call` outcomes are discriminated;
an `input_required` result on this task-aware path is manual. Use
`TaskClient.poll` to wait for input or a terminal task, with an abort signal
and bounded poll count.

### Observability and UI

`traceMeta` propagates version-00 W3C trace carriers in request metadata.
`observe` wraps a tool with a duration and bounded-enum outcome. The
`TelemetrySink` interface and `otelSink` adapter export only the fixed
MCP/GenAI enum dimensions, not request state, arguments, contents, resource
URIs, trace baggage, principal IDs, or exception messages.

`appResource` and `registerAppResource` publish HTML with MIME
`text/html;profile=mcp-app` and CSP metadata (explicit HTTPS origins only,
no wildcards). The SDK tool can advertise its link using `uiToolMeta`.
`appResult` returns a compact separate structured summary; `appBundle`
also validates URI binding and prevents the full HTML from being included in
the model result. The host is responsible for actually sandboxing the app.

### Security

`withBearerAuth(handler, { policy, verifyToken })` wraps any Fetch API
handler as an OAuth 2.1 resource server. The host-supplied `verifyToken`
hook validates the bearer token (JWT, introspection, ...) and returns an
`AccessGrant`; Blitz never parses tokens and never logs or echoes them.
Missing credentials get a `401` with `WWW-Authenticate: Bearer
resource_metadata="..."`, malformed credentials or query-string tokens a
`400 invalid_request`, failed verification or an audience mismatch (exact
RFC 8707 resource match) a `401 invalid_token`, and missing scopes a `403
insufficient_scope` step-up challenge listing the sorted required scopes.
On success the handler receives `{ grant, authInfo }`; pass `authInfo` to
`McpHttpHandler.fetch(request, { authInfo })`. `authorize(policy, grant)`
exposes the same decision without HTTP. `protectedResourceMetadataHandler`
serves validated RFC 9728 metadata at the well-known path derived by
`protectedResourceMetadataUrl`.

The module also validates authorization server metadata (PKCE `S256`
required), RFC 9207 issuers, stable CIMD draft-00 fetch outcomes
(`checkCimdFetch`; draft-03 only when the caller passes
`{ previewValidators: { "03": draft.checkCimdFetch } }` from the
experimental entrypoint), decoded DPoP proofs (`verifyDpopBinding`,
`jwkThumbprint`, `accessTokenHash`, and `verifyDpop` with host signature and
replay hooks), and RFC 8693 token-exchange forms and responses.

`createLockfile`, `verifyLockfile` and `verifySnapshot` pin tool lists,
Server Cards and skill manifests by canonical-JSON SHA-256 and fail closed
on any missing, extra or changed pin. `auditTools`, `auditSkillMetadata`
and `lintStrictSchema` return sorted, deterministic findings for CI
(`hasErrors(findings)`): strict structured-output schema rules, annotation
consistency with declared behavior, hidden characters, instruction
injection markers and secret-like values.

### CodeAct

One small tool gives a model a typed SDK and lets it fetch, filter and combine
data in one program, instead of listing every function as a tool.

```ts
import { z } from "zod";
import { CodeAct, NamespaceRegistry, readMethod, registerCodeActTool } from "blitz-mcp/codeact";
import { attachOverflowStore, MemoryOverflowStore } from "blitz-mcp/resources";

const registry = new NamespaceRegistry({
  root: "sdk",
  namespaces: {
    notes: {
      description: "Sample notes",
      methods: {
        search: readMethod({
          effect: "read",
          summary: "Search notes",
          input: z.object({ query: z.string() }),
          output: z.object({ items: z.array(z.string()) }),
          example: 'return await sdk.notes.search({ query: "sample" })',
          handler: ({ query }, { signal }) => searchNotes(query, signal),
        }),
      },
    },
  },
});
const store = new MemoryOverflowStore();
const codeact = new CodeAct({
  registry,
  overflow: { mode: "resource_link", store, inlineBytes: 16_384, ttlMs: 300_000 },
});

// Inside the server factory:
registerCodeActTool(server, "notes_read", codeact, {
  description: 'Read notes with a program. Start with {"help":"index"}.',
  resolve: (ctx) => ({ context: undefined, principal: principalOf(ctx) }),
});
attachOverflowStore(server, store, store.root, principalOf);
```

`help` accepts `index`, namespaces, exact functions or a comma-separated batch
and returns compact declarations with a `catalog_digest`. `code` is an async
function body in erasable TypeScript or JavaScript that returns JSON data.
Failures use one envelope, `{ code, symbol, invalid_field, message,
valid_options, expected_signature, hint }`, without stack traces. Throw
`CodeActError` from a handler to add an application error; other exceptions
are reported without their message.

Only read methods can be registered, so a program has no write binding to
call. Blitz cannot prove that a handler is free of side effects; that remains
the author's responsibility. The deadline, SDK call limit and result limit are
enforced outside the runner. One instance runs `maxConcurrent` programs (8) and
queues `maxQueued` more (32); further requests fail with `busy`. Create it once,
outside the server factory, or the limit does not apply. A queued request waits
for at most its own `timeout_ms`.

A program is checked in a shared worker thread before it runs, because parsing a
hostile one could block the host. A check that takes three seconds is refused and
the thread replaced. Under Node's permission model, start the host with
`--allow-worker`.

A result carries the data in `structuredContent` and again as JSON text, for
clients that read only `content`. Set `textContent: false` if none do. Use overflow mode `inline_bounded` behind a broker
that stores large results itself.

`SubprocessRunner`, the default, starts a Node process per program with an
empty environment, no file or process permission, no string code generation and
a realm containing only ECMAScript built-ins and the SDK. **It is not a
sandbox for hostile code**: Node's permission model does not make that claim and
does not cover the network on Node 24. On Linux, add bubblewrap:

```ts
const runner = new SubprocessRunner({
  wrap: bwrapSandbox({
    bwrapPath: "/usr/bin/bwrap",
    limits: {
      parent: "/sys/fs/cgroup/system.slice/my-server.service",
      memoryBytes: 256 * 1024 * 1024,
    },
  }),
});
```

This removes network and host file access. A seccomp filter for x64 and arm64
refuses sockets, new namespaces, tracing, mounting, io_uring, BPF, keyrings and
similar calls. The filter lists what is refused; it is not an allowlist.

`limits` is optional, and without it a program can exhaust the host's memory. It
gives each program a cgroup with a memory limit, no swap and at most
`maxProcesses` (64) processes and threads. The server must run below a delegated
cgroup, for example in a systemd service:

```ini
[Service]
Delegate=yes
DelegateSubgroup=server
MemoryMax=4G
CPUQuota=200%
```

`bwrapSandbox` throws when it cannot set these limits. There is no CPU limit per
program, only `timeout_ms`; use the service's `CPUQuota` for the total. The
sandbox shares the host kernel. For programs from an adversary, implement
`CodeActRunner` over workerd or a VM.

A host with its own transport and storage can use `CodeActEngine` from
`blitz-mcp/codeact/core`. It needs only Zod and always takes an explicit runner.

#### QuickJS and Cloudflare Workers

`QuickJsRunner` runs each program in a new QuickJS machine instead of a process. It starts in about 1 ms
and also works in workerd. Install the exact peer version, `npm install quickjs-wasi@3.6.2`:

```ts
import { CodeActEngine, NamespaceRegistry } from "blitz-mcp/codeact/portable";
import { QuickJsRunner } from "blitz-mcp/codeact/quickjs";
import wasm from "quickjs-wasi/quickjs.wasm"; // In Node: WebAssembly.compile(await readFile(...))

const engine = new CodeActEngine({ registry, runner: new QuickJsRunner({ wasm }) });
const outcome = await engine.run({ code }, { context: undefined });
```

- Programs are JavaScript. To accept TypeScript in Node, use the engine of `blitz-mcp/codeact/core`
  with the same runner.
- **A computing program blocks its thread** until the deadline, or until `maxInterrupts` where the clock
  stands still during a computation, as on Workers. Give it a process or Worker of its own.
- `maxHeapMiB` (32) and `maxArgumentBytes` (64 KiB) limit one program. The machine gives a program no capability
  besides the SDK, but it does not replace the sandbox of its process.

The [workerd example](../../examples/codeact-workerd/) is complete. See
[ADR 0010](../../docs/adr/0010-portable-codeact.md).

TypeScript stripping uses Node's `module.stripTypeScriptTypes`, which prints one
`ExperimentalWarning` to stderr per process.

### Broker (opt-in)

`DiscoveryCache.load(target, discover)` returns a server's tool catalog without
starting the server when its content is unchanged. The key covers the digest of
the symlink-resolved executable, arguments, declared `inputs` and the protocol
version. Declare an interpreter's script in `inputs`; only `command` is hashed
automatically. Launch the `ResolvedTarget.command` passed to `discover`.

`ToolPolicy` holds the operator's `read` or `write` effect and required scopes
for each tool. Server annotations are ignored. Unclassified tools, tools
without scopes and empty grants are denied. `brokerCall` authorizes before it
invokes and rejects results over `maxResultBytes`; it bounds what is forwarded,
not what the transport buffers. `IdleReaper` shares a lazily started process
while leased and stops it after the idle period; `stopProcess` is a suitable
stop helper. Connecting to servers remains the application's task.

### Experimental 2027-03-30

Only import `blitz-mcp/experimental/2027-03-30` when explicitly working
with the draft. Call `negotiatePreview({ preview: true, requested,
peerExtensions })`; `previewMeta` and extension builders require that
negotiation. With `preview: false` the gate returns the released protocol
and no experimental extensions. The module supplies local draft types and
policies for restored embedded metadata, CIMD draft-03 document checks,
metadata-first files and upload requirements, interceptor ordering and
application, cursor/event deduplication, variants, and conditional resource
operations. These **local projections** intentionally do not claim that
SDK 2.4.0 implements the proposed 2027 transport or release; no uploads,
external calls, automatic mutating filesystem actions, or draft
advertisement occur from a default entrypoint.

## Local interoperability helper

After building, start an ordinary SDK server on an ephemeral loopback port:

```sh
./bin/interop server --port 0
# stdout: {"endpoint":"http://127.0.0.1:<port>/mcp","protocolVersion":"2026-07-28"}

./bin/interop client http://127.0.0.1:<port>/mcp
# emits one JSON result; exits nonzero on failure
```

The synthetic contract is:

- `echo`: input `{"text":"..."}`, structured output `{"text":"..."}`
- `resources/read` at `mem://samples/notes.txt`: `Sample notes`
- `skills/list` and `skills/get`: `skill://demo/SKILL.md` (static,
  verified via `resources/read`)
- `overflow`, `app`, `confirm` and `start_task` exercise the corresponding
  extensions using synthetic values.

For automated interop, the helper also accepts the same method-oriented flags
as the Go fixture. For example:

```sh
./bin/interop -mode=server -transport=http -addr=127.0.0.1:8080
./bin/interop -mode=client -transport=http -endpoint=http://127.0.0.1:8080/mcp -method=tools/call -tool=echo -text=hello
./bin/interop -mode=client -transport=stdio -method=skills/list
```

Use `-uri=...` for resource/skill/task IDs and `-params='{"name":"echo","arguments":{"text":"hello"}}'`
for explicit tool-call parameters. Each method-mode client prints a single
JSON result (including the wire result discriminator).

`server --stdio` serves the same fixture over the official strict STDIO
entry, with only MCP messages on stdout. A client can also launch any
compatible fixture via `client --stdio COMMAND [ARGS...]`. Both modes are
intended solely for deterministic cross-language smoke tests, not production
hosting.

## License

Apache-2.0.

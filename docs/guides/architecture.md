# Architecture: composable stateless server and client

Blitz v2 targets released MCP **2026-07-28**, with optional negotiated
extensions layered on the official SDKs. It is not a single trusted Rust
execution core behind sidecars, a sandbox distribution or a mandatory
application surface. Use the SDK directly where no Blitz policy is needed.

## Request and policy boundary

```mermaid
flowchart TD
    C["Application client + official SDK"]
    B["HTTP/stdio transport and modern envelope"]
    P["Trusted host authorization / limits / routing"]
    S["SDK dispatch + selected Blitz policies"]
    A["Application tools"]
    D["Skill and resource providers"]
    W["Continuation, overflow and task stores"]
    M["Bounded telemetry sink"]
    C <--> B
    B <--> P
    P <--> S
    S --> A
    S --> D
    A --> W
    D --> W
    S --> M
```

A stateless request carries the protocol version and client capabilities
in `params._meta`. The client negotiates with `server/discover`, and
HTTP routing mirrors agree with the body. Validate the request and
resource-server grant at the host boundary, then apply application
authorization for the method, tool, resource or task. The SDK owns
transport, framing and its ordinary method dispatch. Handler results
are ordinary MCP JSON-RPC result objects; inspect `resultType` before
reading the result. There is no compatibility handshake or session
fallback. A subscription stream is request-scoped and finite.

The following paths are independent integration points, not a required
import set.

## Modules across four languages

TypeScript subpaths are relative to `blitz-mcp`, Rust names to the
`blitz-mcp` facade (independent `blitz-*` crates also available), Go
paths to `github.com/dravengarden/blitz-mcp/sdk/go`, and Python paths to
`blitz_mcp`. See the [SDK READMEs](../INDEX.md#language-sdks) for
signatures and working snippets.

| Boundary | TypeScript | Rust | Go | Python |
| --- | --- | --- | --- | --- |
| Core/SDK | `createServer`, `createHttpHandler`, `registerTypedTool` | `protocol::Stable`, rmcp `ServerHandler` | `protocol.NewServerWithOptions`, `protocol.AddTool` | `Server`, `protocol.Tool` |
| Skills | `skills.attachSkills`, `loadDirectorySkills` | `skills::Catalog`, provider implementations | `skills.FSProvider`, `RegisterWithTTL` | `skills.SkillCatalog`, directory/memory providers |
| Resources | `resources.UriTemplate`, `overflowMiddleware` | `resources::ResourceRouter`, `OverflowLayer` | `resources.ResourceTemplate`, `RegisterOverflow` | `resources.ResourceRouter`, `OverflowMiddleware` |
| Discovery | `discovery.installOrderedToolCatalog` and document helpers | `discovery::ToolCatalog`, card/catalog/Registry helpers | `discovery.Routing`, `Mount`, `BudgetMiddleware` | `discovery.ServerCard`, `AiCatalog`, `RegistryServer` |
| MRTR | `mrtr.ContinuationCodec`, `requireInput` | `mrtr::ContinuationCodec`, form/URL helpers | `mrtr.Codec`, `AEADCodec`, `Form`, `URL` | `mrtr.ContinuationCodec`, `input_required` |
| Tasks | `tasks.TaskManager`, `attachTasks` | `tasks::TaskRegistry`, store interface | `tasks.Register`, `Create`, `CreationMiddleware` | `tasks.TaskManager`, memory/SQLite stores |
| Security | `security.withBearerAuth`, pins/audit | `security::BearerAuthLayer`, `Lockfile` | `security.RequireBearer`, pins/audit | `security.BearerAuthMiddleware`, pins/audit |
| Observability | `observability.traceMeta`, `observe`, `otelSink` | `observability::TraceContext`, `TelemetryLayer` | `observability.Receiving`, `Middleware`, `OTel` | `observability.Telemetry`, context helpers |
| UI | `ui.registerAppResource`, `appBundle` | `ui::AppResource`, `model_summary` | `ui.Bind`, `Register`, `Summary` | `ui.App`, `bind_tool`, `summary_result` |
| Client | `client.connectHttp` and feature-specific adapters | `client::Client::connect` | `client.NewWithOptions`, SDK session helpers | `Client`, domain helpers |

SDKs retain their native language interfaces: TypeScript uses strict
typed ESM exports, Rust features and Tower composition, Go explicit
context propagation, and Python typed async services. The
[shared JSON Schema subset](../../spec/README.md) and
[behavioral corpus](../../conformance/README.md) give cross-language
wire consistency, not identical application APIs.

## State ownership

| Module / data | Minimal single-process choice | Multi-replica or persistent design |
| --- | --- | --- |
| Discovery and tool descriptions | Immutable deterministic catalog | Versioned deployment snapshot; stable order per authorized view |
| Skills | Trusted directory snapshot or embedded bytes | Same reviewed immutable manifests and file assets on each replica |
| Static/template resources | Bounded provider | Authorized readers over a shared or consistently versioned data source |
| Overflow | Memory TTL store | Pluggable shared store with ownership, byte/entry limits and TTL |
| Response cache | Client cache per origin and full authorization context | Explicitly scoped sharing only for public data; invalidate on changes |
| MRTR | Signed opaque continuation | Compatible securely managed keys, clocks and reauthorization across replicas |
| Tasks | Memory records and local workers | SQLite for local restart persistence, durable scheduler/store for distributed work |
| Subscriptions | Request-scoped notification stream | Authorized filters, bounded listeners, new subscriptions and read on loss |
| UI | Resource plus summary | Trusted host renderer with restrictive resource CSP and sandbox |
| Telemetry | Bounded local sink | Reviewed exporter and instrumentation; trace carriers not labels |

For edge hosting, keep immutable inputs outside the per-request server
factory. Read-only embedded Skills/resources can eliminate a runtime
filesystem dependency, as in the
[TypeScript edge example](../../examples/ts-edge-skills-resources/README.md).
Stateful operations cannot assume that a request comes back to the
replica that generated an overflow URI or task ID. The host owns
storage consistency, key management, authorization and recovery.
The [Go gateway](../../examples/go-gateway-registry/README.md) shows
separate admission lanes and a bounded stream lifetime.

MRTR tokens are authenticated, often signed rather than encrypted.
Tasks persist status independently of the transport; creating a task
does not schedule a durable job automatically, and cancellation is
cooperative. For application effects see
[Application writes and recovery](writes-and-receipts.md).

## Trust and observation

Apply the same access policy to every exposed view, including metadata
and resources. Use private caching for personalized views; don't
interpret cache hints, schema annotations, trace context, a skill
manifest or a UI interaction as authorization. Verify reviewed
canonical JSON pins and raw skill bytes independently. OAuth access
verification and DPoP signature/replay checks require real host hooks.
Keep authorization-relevant context out of user-controlled metadata.
Do not export credentials, content, unrestricted strings or identities
in metric attributes. The [security chapter](../../knowledge/supply-chain-and-auth.md)
and [field-observation guide](../field-observation.md) give the review
boundaries.

## Preview isolation

Stable entrypoints have no draft dependency at runtime. The
2027-03-30 schema corpus is separate; a stable schema cannot depend
on a draft schema. Opt into the Rust feature, TypeScript subpath,
Go experimental package or Python experimental module only with
the explicit preview policy and negotiated peer extensions. Some
live preview adapters use the released SDK transport with draft
extensions; see [the preview chapter](../../knowledge/frontier-2027-03-30.md).
The default build remains the released protocol.

For prior architecture decisions see the [ADR index](../adr/README.md).
The historical sandbox and transactional CodeAct design remain on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1));
they are not components of v2. The current read-only engine is described in
[ADR 0009](../adr/0009-codeact-first.md).

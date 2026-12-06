---
id: stateless-architecture
title: "Chapter 1 — Stateless MCP 2026-07-28 Architecture & Edge Scalability"
direction: decision-guide
confidence: provisional
sources:
  - spec/README.md
  - spec/2026-07-28/core.schema.json
  - conformance/discovery/vectors.json
  - examples/ts-edge-skills-resources/README.md
  - examples/go-gateway-registry/README.md
  - tools/README.md
model_and_client: "No live model trials; pinned TS, Rust, Go and Python SDKs; reference checker and synthetic example designs"
workload_scope: "Released stateless discovery, request routing, read-mostly replicated services and explicit application state"
sample_size: "27 discovery vectors and four SDK/example implementations; zero load, latency or model trials"
order_and_cache_control: "Fixed synthetic RPC inputs; separate cold/warm and replica experiments needed for performance claims"
promotion_criteria: "Exercise equal functionality on multiple replicas with authorization and stream-loss checks; require preregistered powered cache-controlled A/B with independent families and decision_rule_ab_v1 go for agent-efficiency claims"
---

# 1. Stateless MCP 2026-07-28 architecture and edge scalability

A service that can answer a question on any replica is easier to scale than
one that first needs to recover a particular client session. The released
MCP profile used by Blitz makes the former the starting point. Statelessness,
however, is a property of the *protocol exchange*, not an instruction to
forget data. A system that keeps an inventory, schedules a review, or retains
a temporary report needs state; it just should not hide that state inside an
MCP connection.

Throughout this book we use an authored example: an inventory service with
regional status bulletins, an occasional detailed report and a human review.
All names, values and domains are synthetic. We will add facilities only as
the workload requires them, rather than introduce a universal agent runtime.

## 1.1 The change in the conversation

Under the Blitz 2026-07-28 profile, discovery is ordinary JSON-RPC, not a
handshake that creates a server-side session. The version and client
capabilities are in each request's `params._meta`; an empty capabilities
object is an explicit declaration. The server reports compatible versions,
capabilities and server identity from `server/discover`. The client accepts
the pinned released revision and computes the intersection of extensions.
It does not retry using a historical lifecycle if the version is unavailable.

Here is the discovery request from the shared contract, with no optional
extensions:

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "server/discover",
  "params": {
    "_meta": {
      "io.modelcontextprotocol/protocolVersion": "2026-07-28",
      "io.modelcontextprotocol/clientCapabilities": {}
    }
  }
}
```

A minimal representative *result object* (inside the JSON-RPC response) is:

```json
{
  "resultType": "complete",
  "supportedVersions": ["2026-07-28"],
  "capabilities": {"tools": {}},
  "ttlMs": 60000,
  "cacheScope": "public",
  "_meta": {
    "io.modelcontextprotocol/serverInfo": {
      "name": "example.test/regions",
      "version": "2.0.0"
    }
  }
}
```

The application can now send `tools/list` and a named `tools/call` with
the same metadata convention. Every new request has its own RPC identifier.
Ordinary results explicitly use `resultType: "complete"`; do not confuse
that discriminator with the application success bit `isError`. In later
chapters the result may instead ask for human input or return a durable
task. Code written on the assumption that all calls return a final
`structuredContent` object will mishandle those alternate results.

Streamable HTTP carries a POST for each request; it can return a stream
within that request (not the legacy HTTP+SSE transport or a persistent
session GET stream). Strict stdio is also available over the SDK's byte
transport. Neither uses `initialize` or `Mcp-Session-Id`. An open
`subscriptions/listen` stream has a finite lifetime and correlation ID,
but a distinct resource read does not require it to be open.

For HTTP, `Mcp-Method` and `Mcp-Protocol-Version` mirror the RPC body;
`Mcp-Name` mirrors a tool name, URI or other applicable target. For a list or
discovery request there need not be a name header. Validate consistency
before routing; a routing hint has no authority to grant access. A client
capability is a feature declaration, not an authenticated identity.

## 1.2 Choose the state boundary explicitly

Separating connection state from application state gives a useful
deployment test: if a replica answering the last request disappears, what
must the next replica know?

| Concern | State owner | What another replica needs |
| --- | --- | --- |
| Protocol version and optional capabilities | Each request and live discovery | Validate them against the same released profile |
| Authorization | Host's resource-server policy | Verify the credential, derive the full trusted authorization context |
| Public bulletins and static Skills | Versioned application snapshot | Same bytes, URIs, schemas and manifest digests |
| Response cache | Client or explicitly scoped cache service | Same origin, request identity, authorization partition and TTL policy |
| Report overflow | Bounded ephemeral store | Read access to the same unexpired payload and ownership record |
| Human input | Authenticated opaque MRTR state | Compatible key, clock, principal and original operation bindings |
| Long-running report | Task store and application worker | Durable task record and a deliberately defined recovery/scheduling policy |
| Notifications | Request-scoped stream plus application change source | A new authorized subscription and current data after stream loss |

A process-local store is entirely appropriate for a one-process demonstration.
It is not appropriate to promise cross-replica overflow retrieval or task
recovery with it. A SQLite task store persists records across process restart
when its storage survives; it is not a distributed job queue by itself.
These distinctions make migration to a shared store a local application
decision, rather than a change to the MCP wire contract.

```mermaid
flowchart LR
    C["Client: discover, list, call, read"]
    G["HTTP boundary: size, auth, route agreement"]
    A["Replica A: SDK + selected Blitz modules"]
    B["Replica B: SDK + selected Blitz modules"]
    I["Immutable public catalog / Skills"]
    S["Application-owned task and overflow stores"]
    C <--> G
    G --> A
    G --> B
    A --> I
    B --> I
    A --> S
    B --> S
```

For an all-public read service, the lower store in the diagram can simply
be absent. Start with an immutable catalog plus a bounded typed read tool.
The TypeScript [edge example](../examples/ts-edge-skills-resources/README.md)
does exactly this: it creates an SDK server per request using embedded
Skills and resource data. Its Worker entry and local Node adapter share the
same Fetch handler. It needs no database, filesystem at request time, or
session affinity. Its deployment template is illustrative, not a claim of
measured performance on a particular edge provider.

An authenticated gateway can route a different way. The
[Go example](../examples/go-gateway-registry/README.md) separates catalog,
read, refresh and stream admission budgets after verifying the routing
mirrors. That keeps an expensive class of requests from consuming all
capacity for inexpensive catalog calls. Choose those lanes and their
limits according to the workload. An open stream consumes connection,
buffer and dispatch capacity even when most other requests are short.

## 1.3 Scale mechanisms, not slogans

Removing a handshake from a cold connection can remove a network round
trip and avoids storing negotiated capabilities at the server. It does not
remove the costs of TLS, authorization, the first discovery, application
I/O, or cold start. If a client must re-discover on every call, or a read
needs a remote store just to find a result, its extra I/O can dominate.

A useful budget model for a cold sequence is

```text
service time = connection + discovery
             + sum(request routing + authorization + handler + response)
             + waiting for durable work or input (if required)
```

This is a decomposition, not a measured latency formula: several calls can
overlap and streams have distinct lifetimes. Keep transport round trips,
model requests and backend operations as separate counts. Eliminating an
RPC does not necessarily eliminate a model turn. Reuse authorized, fresh
discovery metadata when the SDK supports it; keep the tools list compact
and stable. [Chapter 4](discovery-and-prompt-cache.md) treats these as cost
decisions rather than proof of prompt-cache discounts.

Use the language-native SDK to own framing, decoding and transport. The
Blitz modules add independently composable policies for Skills, resources,
discovery, MRTR, tasks, security, observability, UI and the client. A
service can adopt just resources and skills; it need not load tasks or
serve a fixed tool catalog. Rust also exposes independent crates and a
feature-selectable facade. The four language [SDK links](../docs/INDEX.md#language-sdks)
are the starting point for API selection, not a cross-language proprietary
envelope.

Protect operational invariants at the entry boundary: restrict body size
and outstanding requests; use finite timeouts and bounded queues; propagate
cancellation; authenticate independently of request metadata; apply
authorization on every access; verify tool input/output. Treat retries
after ambiguous side effects as an application-level correctness problem,
not a convenience of stateless HTTP.

## 1.4 Lab: inspect the released contract and a real edge sample

From the root of this repository, in the pinned Nix environment:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py
nix develop --no-update-lock-file -c examples/ts-edge-skills-resources/smoke.sh
```

The first command checks authored wire shapes and policy outcomes, including
missing per-request metadata, incompatible versions and stable discovery
without preview extensions. The second builds and tests a real local
HTTP sample; it uses the actual SDK and synthetic data, not an LLM.
Read the edge example before testing and follow its loopback-only hosting
instructions.

As a design exercise, draw two replicas of the sample. Mark every place
bytes can change, and decide how a catalog update atomically replaces the
entrypoint and its manifest. Describe what the second replica returns
after a resource expires, an authorization context is revoked or a
subscription disconnects. For the more stateful Rust report sample, identify
exactly which store survives restart and which does not.

## 1.5 What the evidence supports

The [discovery vectors](../conformance/discovery/vectors.json) specify
deterministic version, metadata and routing checks. They and the example
designs establish a plausible architecture, not a measured throughput
improvement. An experiment comparing a session-based implementation with
a stateless replica set would need equal authorization, identical tasks
and result contracts, controlled warm/cold discovery and caches, concurrency
and replica-loss tests, and independent success/latency measures. A
claim about agent efficiency would additionally require the powered
evidence gate in [Chapter 7](observation-and-ab-flywheel.md).

The old v0.1 CodeAct runtime and compatibility protocol are a different
design, archived on [release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1).
Blitz v2 is a collection of composable MCP adapters, not a new sandbox
runtime. The next chapter introduces instructions as verified, selectively
loaded resources instead of adding another execution environment.

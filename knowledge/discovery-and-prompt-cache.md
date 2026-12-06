---
id: discovery-and-prompt-cache
title: "Chapter 4 — Discovery, Server Cards (SEP-2127), Registry (server.json) & Prompt-Cache Economics"
direction: pattern
confidence: provisional
sources:
  - spec/2026-07-28/discovery.schema.json
  - conformance/discovery/vectors.json
  - spec/README.md
  - tools/measure_surface.py
  - benchmarks/datasets/tools-list.json
  - benchmarks/datasets/tools-list-reconnect.json
  - benchmarks/README.md
  - examples/go-gateway-registry/README.md
  - examples/validate_registry.py
model_and_client: "No live model or provider cache observations; authored ordered catalogs and pinned SDK discovery adapters"
workload_scope: "Pre-discovery of HTTP remotes, authorized runtime catalogs, schema budgets and stable reconnect prefixes"
sample_size: "27 discovery vectors, two reconnect snapshots of one 14-tool catalog, four Registry templates; zero model trials"
order_and_cache_control: "Object-member order and RPC IDs differ in snapshots; tool order retained; fixed TTL and scope; provider cold/warm effects unmeasured"
promotion_criteria: "Demonstrate discovery and header correctness across supported SDK pairs, then measure client loading and provider cache usage on preregistered independent randomized cache-controlled families with powered decision_rule_ab_v1 go"
---

# 4. Discovery, Server Cards, Registry and prompt-cache economics

Imagine services for regional bulletins, reporting and human review.
Before the client selects a tool, it needs to know which service exists,
where to contact it, what protocol it speaks and what the caller may
do. No single catalog should answer all of those questions for all
callers. Static discovery should be shareable; capability negotiation
and application authorization need fresher, scoped information.

## 4.1 Four distinct artifacts

| Artifact | Publisher / consumer | Answers | Must not be used as |
| --- | --- | --- | --- |
| Registry `server.json` | Release maintainer / registry and installers | Package/server identity, version and connection information | Proof of a particular deployment's current tools or authority |
| Domain AI Catalog | Site operator / discoverer | Which server cards this domain wants to make discoverable | A list of private tenant capabilities |
| SEP-2127 Server Card | Service operator / pre-discovery client | Server identity, description and supported connection options | A copy of the runtime `tools/list` |
| `server/discover`, then authorized list calls | Running server / actual client | Supported versions, live capabilities and the permitted tool/resource/skill view | The client's authorization grant or provider prompt cache |

For a hypothetical public inventory service at
`https://example.test/mcp`, a Server Card at
`https://example.test/mcp/server-card` might be:

```json
{
  "$schema": "https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json",
  "name": "example.test/inventory",
  "version": "2.0.0",
  "description": "An authored inventory sample.",
  "remotes": [
    {
      "type": "streamable-http",
      "url": "https://example.test/mcp",
      "supportedProtocolVersions": ["2026-07-28"]
    }
  ]
}
```

At the domain's `/.well-known/ai-catalog.json`, an entry can point to
this card:

```json
{
  "specVersion": "1.0",
  "entries": [
    {
      "identifier": "urn:air:example.test:mcp:inventory",
      "type": "application/mcp-server-card+json",
      "url": "https://example.test/mcp/server-card"
    }
  ]
}
```

The profile also allows an inline card instead of the URL; giving both
is ambiguous. Publish a stable, minimal public description with verified
endpoints. Do not put restricted tool definitions, personalized hints
or sensitive operational configuration in those documents.

The Registry publication for the same service is separately validated:

```json
{
  "$schema": "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json",
  "name": "example.test/inventory",
  "version": "2.0.0",
  "description": "An authored inventory sample.",
  "remotes": [
    {"type": "streamable-http", "url": "https://example.test/mcp"}
  ]
}
```

The Registry schema date is not the MCP wire version. A registered remote
still needs modern discovery. The four [example manifests](../examples/README.md)
are reserved-domain publishing templates, not live endpoints.
`examples/validate_registry.py` checks their supported Registry
projection. Use the official Registry specification referenced in
[spec/README.md](../spec/README.md) when adding other publication modes.

## 4.2 Routing and discovery without session state

A client can find a card from its trusted configuration or a catalog,
inspect the supported remote, and perform `server/discover` at the chosen
endpoint. The authoritative negotiation is the live result, or a still
valid prior discovery from the same origin and authorization context when
the SDK supports it. Advertised transport metadata is not proof that an
extension is implemented.

Once connected, all requests carry the metadata from Chapter 1. A
gateway can classify each request before invoking application handlers.
Under the HTTP routing standardization (SEP-2243), for example:

| RPC | `Mcp-Method` | `Mcp-Name` |
| --- | --- | --- |
| List tools | `tools/list` | Omitted |
| Call a lookup | `tools/call` | `lookup` |
| Read a note | `resources/read` | `mem://samples/notes.txt` |
| Poll a task | `tasks/get` | Its task ID |

Every request also carries the corresponding `Mcp-Protocol-Version`.
Header names compare case-insensitively; values agree with the parsed
method, version and applicable target. Mismatches are refused before
dispatch. Route hints may be used for bounded admission lanes or
observability categories; authentication and operation-level permissions
remain separate.

Pin the SDKs and document actual coverage. The present interop harness
documents a named-method limitation on the TypeScript/Rust clients
against the Python HTTP server for `skills/get` and
`resources/directory/read`. The common manifest/file-integrity path is
tested in those pairs and the named methods directly on all servers.
Do not hide the discrepancy with a compatibility proxy or advertise
untested client support.

## 4.3 Deterministic catalogs: identity before compression

Begin with an honest schema for a typed application operation. The
description should explain what it does, important units and side
effects. Use a suitable input object schema and a structured object
output schema where the result has a stable shape. Provider strict-mode
compatibility is an additional policy, not a universal constraint on
all valid MCP schemas. Chapter 6 discusses the distinction. Move lengthy
examples and procedures to verified Skills and large optional data to
resources rather than turning the tool description into a manual.

For the same application version, negotiated capabilities and authorized
view:

- Reject duplicate names and invalid application schemas.
- Sort the live `tools/list` by tool name, regardless of registration
  order or replica.
- Bound the catalog's canonical input and output schema bytes. The
  shared policy sums each present schema's compact canonical UTF-8
  encoding. It does not count tool descriptions in that particular
  budget; measure the whole prefix separately.
- Keep result hints stable when the content and cache policy have not
  changed. Filter across all list/read/get paths, not only selection
  interfaces. Expiry, access changes and actual schema revisions
  legitimately change the view.

Stable ordering matters because a provider may cache a prefix that includes
tool definitions. Object-member order is immaterial to JSON semantics
but might affect a particular client's serialized prompt. Array order
is material to the profile's reproducible prefix digest, so do not sort
a captured, incorrectly ordered tool array just to pass a measurement.

## 4.4 Three different costs

There are three layers often called a cache:

1. **MCP response freshness**: SEP-2549 `ttlMs` / `cacheScope` on eligible
   results. An authorized cache hit can remove an RPC; it says nothing
   about the model's billing.
2. **Stable descriptor prefix**: the ordered catalog and instruction
   snapshot delivered to the client. Efficient structural loading may
   reduce its size or avoid invalidation on reconnect.
3. **Provider prompt cache**: the model provider's reuse of some input
   processing. A stable canonical digest is a useful diagnostic, not
   evidence of a provider hit, cache eligibility, tokenizer count or
   price.

To compare loading designs, keep a ledger per model request with
uncached input $U$, cache-read input $R$, cache-write input $W$, and
output $O$ (plus separately counted reasoning if the provider reports
it that way). A monetized total would sum
$c_u U + c_r R + c_w W + c_o O$ with the actual provider's non-overlapping
usage categories and pinned pricing. No rates are assumed here. One
extra model turn may re-process a long conversation prefix; its cost
can exceed savings in a few short descriptors. A network RPC executed
by a client without requesting another model completion is not that
kind of turn.

Small predictable surfaces can keep ordinary flat typed tools; a
larger catalog may benefit from a client's native search or verified
Skills. Assess whether additional loads or schema-selection turns
defeat the savings. Do not conflate the provider-submitted deferred
catalog with model-visible context.

## 4.5 Lab: reproduce a stable prefix

```sh
nix develop --no-update-lock-file -c python3 tools/measure_surface.py
nix develop --no-update-lock-file -c python3 examples/validate_registry.py
nix develop --no-update-lock-file -c examples/go-gateway-registry/smoke.sh
```

The two authored catalog snapshots in
[benchmarks/datasets](../benchmarks/datasets/) differ in RPC ID and
object-member order. The meter reports 14 ordered tools, 5,554 canonical
schema bytes under a 65,536-byte budget, an 8,033-byte prefix and an
8,092-byte result for each snapshot; prefix digests and the 1,000-ms
public cache policy agree. This is one reproducible example, not a
recommended universal byte budget or measured cache hit. The live
[interop matrix](../tools/README.md) repeats list calls on independent
client invocations rather than relying only on the authored snapshots.

Design a comparison with two catalogs for the same allowed operations.
Measure both full-list and loaded-prefix sizes; keep versions, user
scope and output quality constant. In a future authorized paired
study, account for failed attempts, search/load calls, LLM requests,
actual usage, cache read/write categories, warm/cold order and successful
completion. Never publish an empirical improvement from this catalog
meter alone.

A small catalog can guide the model quickly, but some work should wait
for the user or outlast the HTTP request. In the next chapter we keep
those waits out of the stateless transport.

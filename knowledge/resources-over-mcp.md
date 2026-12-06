---
id: resources-over-mcp
title: "Chapter 3 — Resources over MCP: URI Templates, resource_link Overflow & subscriptions/listen"
direction: pattern
confidence: provisional
sources:
  - spec/2026-07-28/core.schema.json
  - conformance/resources/vectors.json
  - conformance/README.md
  - benchmarks/run.py
  - benchmarks/datasets/overflow-cases.json
  - benchmarks/datasets/cache-cases.json
  - examples/rust-ops-mrtr-tasks/README.md
  - examples/go-gateway-registry/README.md
model_and_client: "No live model; reference checker, deterministic byte comparison and pinned SDK example clients"
workload_scope: "Bounded resource reads, large structured reports, fresh/stale cache cases and filtered inventory updates"
sample_size: "30 resource vectors, three overflow size cases and six cache policy cases; zero model trials"
order_and_cache_control: "Fixed UTF-8 inputs and synthetic clocks; no inference timing or provider-cache measurements"
promotion_criteria: "Demonstrate tenant-safe storage and reconnect behavior across replicas; use powered randomized cache-controlled A/B including link-follow rate, actual model usage, and decision_rule_ab_v1 go for efficiency claims"
---

# 3. Resources over MCP: URI templates, overflow and subscriptions

A typed inventory tool may answer that twelve records are late, but the full
report may contain pages of detail. Sometimes the user wants all of it;
often the model only needs the count. The service can expose both without
making every call carry the whole report into the model. MCP resources let
a client address information independently of the tool that produced it.

The design has three separate responsibilities: identify and authorize
the resource; control how many bytes are materialized; and tell the client
when its view is stale. A good URI does not solve either of the other two.

## 3.1 Address information, not a filesystem

Use `resources/list` for concrete resource descriptors and
`resources/templates/list` for parameterized identities. For example, a
report service can advertise:

```json
{
  "resultType": "complete",
  "ttlMs": 60000,
  "cacheScope": "public",
  "resourceTemplates": [
    {
      "name": "Report slice",
      "uriTemplate": "mem://samples/reports/{file}{?start,limit}",
      "mimeType": "text/plain"
    }
  ]
}
```

RFC 6570 expansion with values `file = quarterly.txt`, `start = 1`,
`limit = 2` yields
`mem://samples/reports/quarterly.txt?start=1&limit=2`. The template saves a
catalog entry for every possible combination. It is not a license for
arbitrary reads. Choose the scheme, authority and root as application
configuration. Decode safely, reject non-canonical or ambiguous matches,
check path-segment containment (not just a string prefix), accept only
known parameters, bound ranges and authorize the resolved identity.
Do not turn a URI path into an operating-system path supplied by the
caller. If using filesystem-backed resources, additionally enforce the
provider's real containment and symlink policy.

Full RFC 6570 expansion is not generally uniquely invertible. The
implementation must either support a documented subset with strict
matching or re-expand known bindings to check exact URI agreement, as
described in the individual SDK guides. Reject unsupported templates
rather than guessing parameters. The TypeScript `UriTemplate` also
infers literal template parameter names at compile time.

`resources/read` returns contents with URIs and optional media types;
the selected representation is text or base64 blob, not both. Byte limits
apply to UTF-8 bytes or *decoded* blob bytes, not Unicode character count
or the length of the base64 string. The limit is inclusive. Bound streaming
reads during collection, not only after allocating the full result, and
apply the same trusted authorization context to both listing and reading.
`mem://` in the examples is an application-chosen URI, not a requirement
that all resources live in memory.

## 3.2 Make overflow a reversible presentation decision

Consider a handler producing a complete typed tool result. A middleware
can measure the canonical result's serialized size and apply an inline
byte threshold. Exactly the threshold stays inline. If the result is
larger, the middleware stores the exact JSON under a short-lived URI and
returns a standard `resource_link` and compact structured summary.

This result object is from the `overflow-link` vector:

```json
{
  "resultType": "complete",
  "content": [
    {
      "type": "resource_link",
      "name": "Full result",
      "uri": "mem://samples/overflow/report-1",
      "mimeType": "application/json",
      "size": 895
    }
  ],
  "structuredContent": {"overflow": true, "sizeBytes": 895}
}
```

The client can read the resource through standard `resources/read`, using
the original origin and authorization context. The stored contents contain
the full original 895-byte JSON result; the resource response has its own
`ttlMs` and private cache scope. The example URI is store-chosen. It
should not encode confidential request arguments. An overflow link is a
reference, not an access token, and expiry, missing payloads and ownership
are checked at read time.

On the model-facing track, describe the overflow summary in the tool's
output contract as well as the ordinary inline result. Otherwise a strict
structured-output client can reject the very result meant to help it.
Preserve the original error indicator; an overflowed error does not become
success. Alternate results such as `input_required` or `task` must not
be converted into a completed summary. Use the typed SDK middleware
(`overflowMiddleware`, Rust `OverflowLayer`, Go `RegisterOverflow`,
Python `OverflowMiddleware`) rather than inventing a proprietary
pagination tool.

Keep a shared store outside a per-request HTTP handler factory. Give it
finite TTL, maximum bytes/entries and admission policy. If storage fails,
return a bounded error or another explicitly supported representation;
never return a link for bytes that were not stored. A multi-replica
deployment needs accessible shared storage or an explicit routing policy
that preserves authorized retrieval. If reports are usually sliced,
register an authorized slice URI template with explicit page bounds over
the stored data. It is an optional application resource, not an automatic
property of a `resource_link`.

## 3.3 Measure link-follow behavior, not just initial bytes

The deterministic [benchmark](../benchmarks/README.md) compares three
authored result sizes at a 1,024-byte threshold. Run
`python3 benchmarks/run.py --codeact` in the pinned shell from the
repository root. In this fixture:

| Case | Inline result bytes | Initial result with overflow | Context if full link followed |
| --- | ---: | ---: | ---: |
| Small | 96 | 96 | 96 |
| Large | 6,726 | 223 | 7,201 |
| Unicode | 3,654 | 223 | 4,129 |

The followed-link quantity includes the initial compact result, the
modeled resource read request and the complete resource read result. It
does not include model-request envelopes or network latency. If the
probability of a full follow is $p$, initial size $S$, followed size $F$,
and inline size $I$, the modeled mean bytes are $S + p(F - S)$.
The large case has a byte-only break-even at
$(6726-223)/(7201-223)$, about 0.93. Above that follow frequency, always
spilling is larger even in this simplified context model. A much lower
frequency may be needed if fetching adds a costly model turn; selective
slices can change the balance.

This calculation is useful for deciding where to instrument. It is not
a measured token count, economic threshold for a real client, or a reason
to hide data needed for a correct answer. Small responses are often best
returned directly, and a domain-specific aggregate may be better than
generic overflow when the complete report is never needed.

## 3.4 Freshness is not authority

SEP-2549 cache hints apply to the indicated result types. A cacheable
read supplies finite `ttlMs` and `cacheScope` (public or private). For
an entry received at time $t_0$, the reference policy permits reuse only
when $0 \le t-t_0 < ttlMs$. At the exact expiry boundary it is stale; zero
TTL is immediately stale. A backward clock or negative TTL is not fresh.

Cache keys distinguish origin, protocol, method, parameters and the
authorization view. A private response must not cross that view. Treat
public sharing across scopes as an explicit configuration decision
for genuinely public data; a hint does not authorize a caller. A cache
hit cannot waive revocation policy. Side-effecting calls, continuations and
other stateful operations are not ordinary read cache entries. Respect
freshness and authorization even when an instruction suggests otherwise.

## 3.5 Use subscriptions as invalidation signals

A client wanting live inventory updates opens a stateless
`subscriptions/listen` request, supplying desired filters. For instance:

```json
{
  "jsonrpc": "2.0",
  "id": "subscription-1",
  "method": "subscriptions/listen",
  "params": {
    "notifications": {
      "resourcesListChanged": true,
      "resourceSubscriptions": ["mem://samples/reports/quarterly.txt"]
    },
    "_meta": {
      "io.modelcontextprotocol/protocolVersion": "2026-07-28",
      "io.modelcontextprotocol/clientCapabilities": {}
    }
  }
}
```

The first notification is `notifications/subscriptions/acknowledged`;
its accepted filter is the requested, supported and authorized
intersection. Every subsequent delivery and the final response use
`_meta["io.modelcontextprotocol/subscriptionId"]` equal to the
subscription's originating request ID. A `notifications/resources/list_changed`
signals a catalog change, whereas `notifications/resources/updated`
identifies a particular subscribed resource. Neither requires the client
to accept an arbitrary pushed replacement value.

On a matching event, invalidate the appropriate cache and read again
when needed. Treat stream loss as loss of freshness knowledge; invalidate
affected entries, reauthorize, reopen an explicit stream and re-read.
Do not infer durable delivery, global event order or stateful session
resumption. Bound the number and lifetime of listeners, the event queue
and work for slow consumers. The experimental Events extension in
[Chapter 8](frontier-2027-03-30.md) has a different cursor/event contract.

## 3.6 Lab: a large report and an inventory stream

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py
nix develop --no-update-lock-file -c python3 -m unittest discover -s benchmarks -v
nix develop --no-update-lock-file -c examples/rust-ops-mrtr-tasks/smoke.sh
nix develop --no-update-lock-file -c examples/go-gateway-registry/smoke.sh
```

The Rust sample's report exceeds its configured 512-byte inline budget,
so the client can inspect its linked data. The Go sample acknowledges a
filtered stream, commits an authored stock revision, and lets the client
correlate the notification before re-reading. These are local synthetic
tests with no model or remote backend.

The [resource vectors](../conformance/resources/vectors.json) address exact
byte boundaries, decoded blobs, mismatched schemes and roots, private
cache partitioning, stream acknowledgment/correlation and error preservation.
They do not verify every host's storage or authorization implementation.
Before adopting the pattern, make a worksheet of report sizes, how often
each report actually needs full contents or slices, expiry/revocation
semantics, and what the client does after a disconnect. Reject any design
that cannot explain a resource link on a different replica.

The resulting small and stable tool surface is useful only if clients
can discover it predictably. Chapter 4 distinguishes discoverable
connection metadata, runtime capabilities and provider cache economics.

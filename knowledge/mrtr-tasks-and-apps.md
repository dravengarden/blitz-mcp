---
id: mrtr-tasks-and-apps
title: "Chapter 5 — Stateless Human-in-the-Loop (MRTR), Durable Tasks (io.modelcontextprotocol/tasks) & MCP Apps (ui)"
direction: decision-guide
confidence: provisional
sources:
  - spec/2026-07-28/mrtr.schema.json
  - spec/2026-07-28/tasks.schema.json
  - spec/2026-07-28/ui.schema.json
  - conformance/mrtr/vectors.json
  - conformance/tasks/vectors.json
  - conformance/ui/vectors.json
  - examples/rust-ops-mrtr-tasks/README.md
  - examples/python-apps-a2a/README.md
model_and_client: "No live humans or models in tests; synthetic input decisions and loopback SDK examples"
workload_scope: "Multi-round form and URL input, persisted report tasks, cooperative cancellation and separate human/model UI output"
sample_size: "15 MRTR, 20 Tasks and 9 UI vectors plus two synthetic integration designs; zero human or model trials"
order_and_cache_control: "Synthetic clocks, explicit state transitions and authored input responses; no cache or behavior study"
promotion_criteria: "Demonstrate reauthorization, restart and race correctness, host consent and UI sandbox policy; run preregistered powered cache-controlled A/B with decision_rule_ab_v1 go for human-loop/agent outcome or efficiency claims"
---

# 5. Stateless human-in-the-loop, durable tasks and MCP Apps

Not every tool call is ready to finish. A user may need to choose which
records belong in a report, a worker may need time to compute it, and a
human reviewer may need a table rather than a textual summary. These
are distinct requirements. Combining them into a single long-running
request with hidden session state makes recovery, consent and rendering
harder to reason about.

| Need | Mechanism | Where the state belongs |
| --- | --- | --- |
| Missing human input before a short call can continue | SEP-2322 multi round-trip requests (MRTR) | Opaque authenticated continuation state, held by the client |
| Work that continues independently of the initiating RPC | SEP-2663 Tasks, `io.modelcontextprotocol/tasks` | Task record and worker owned by the service |
| Interactive human view of an application result | MCP Apps, `io.modelcontextprotocol/ui` | Separately fetched UI resource rendered by the host |
| Application authorization or irreversible effects | Host policy and domain transaction/recovery logic | Trusted application boundary, not a UI click or task handle alone |

A normal completed tool result is sufficient for the other cases. Negotiate
each optional extension and supported input mode; do not return results
that the client's codec cannot handle.

## 5.1 MRTR: ask, release the request, resume

MRTR returns `resultType: "input_required"` rather than blocking the
server on a callback from the same session. An example form result from
the shared suite asks for a report title:

```json
{
  "resultType": "input_required",
  "requestState": "opaque-form-state",
  "inputRequests": {
    "choice-1": {
      "method": "elicitation/create",
      "params": {
        "mode": "form",
        "message": "Choose a report title.",
        "requestedSchema": {
          "type": "object",
          "properties": {
            "title": {"type": "string", "minLength": 1},
            "includeNotes": {"type": "boolean"}
          },
          "required": ["title"]
        }
      }
    }
  }
}
```

The client host handles the elicitation according to its declared
capabilities and user interaction policy. An accepted form can return
`{"action":"accept","content":{"title":"Sample report"}}`. A declined or
cancelled response carries its action rather than invented form values.
URL Mode requests user interaction at a URL; acceptance does not contain
form data. The host must verify the intended origin and present the URL
through a trusted interaction, not silently visit or authorize it.

After obtaining responses the client sends a new RPC with the *original
method and arguments*, the opaque `requestState`, and a keyed
`inputResponses` map. For the sample tool, the resumed parameters look
like:

```json
{
  "name": "summarize",
  "arguments": {"text": "Sample."},
  "requestState": "opaque-form-state",
  "inputResponses": {
    "choice-1": {"action": "accept", "content": {"title": "Sample report"}}
  },
  "_meta": {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientCapabilities": {
      "elicitation": {"form": {}}
    }
  }
}
```

The opaque string in the illustration is a fixture, not a usable
continuation token. Application code verifies real tokens before trusting
any state. The shared fixtures check the claim binding
`issuedAtMs <= nowMs < expiresAtMs`, verified principal, original RPC
method and application name. Bind the exact planned arguments, pending
input schema and intended effect in server-owned authenticated state too.
Validate response keys and form values against what was actually asked.
Reauthorize with current permissions on the resumed call.

The SDK adapters support authenticated continuation codecs: HMAC-signed
state (TS, Rust, Go and Python) and a Go AEAD option when confidentiality
is needed. Signing does not encrypt. Never include secrets in visible
tokens. Manage a securely provisioned shared key and its rotation across
replicas, use a finite TTL, and reject stale and mismatched state. The
host—not the LLM or an instruction file—owns the decision to ask a human
or accept a response.

MRTR does not make an operation exactly once. A repeated accepted request
after a timeout might still invoke the handler. Design application-level
idempotence, transactional effects or a persistent operation record and
reconciliation when needed. The
[Rust operations sample](../examples/rust-ops-mrtr-tasks/README.md)
uses an authored set of staging snapshots: deleting the already absent
synthetic snapshot is a no-op. That narrow example says nothing about
arbitrary external effects. A lost reply for an uncertain production
mutation is not permission to repeat it.

## 5.2 Tasks: persist before publishing a handle

If report calculation continues while the client goes away, representing it
as a series of short continuation calls is inconvenient. Instead, a
negotiated Tasks tool returns a server-directed task. The creation result
is flat, for example:

```json
{
  "resultType": "task",
  "taskId": "sample-task",
  "status": "working",
  "createdAt": "2026-07-28T12:00:00Z",
  "lastUpdatedAt": "2026-07-28T12:00:00Z",
  "ttlMs": 60000,
  "pollIntervalMs": 1000
}
```

Store the initial record atomically before returning the ID. Ownership
and expiration apply to every `tasks/get`, `tasks/update` and
`tasks/cancel` call, with the extension in per-request capabilities.
Clients poll at the indicated interval under a deadline; do not issue
unbounded tight polling loops.

```mermaid
stateDiagram-v2
    [*] --> working: persist creation
    working --> input_required: worker needs input
    input_required --> working: valid tasks/update
    working --> completed: worker commits result
    working --> failed: worker reports failure
    working --> cancelled: worker acknowledges cancellation
    input_required --> cancelled: worker acknowledges cancellation
    completed --> [*]
    failed --> [*]
    cancelled --> [*]
```

This diagram highlights the common flow; the vector suite defines allowed
transitions and invalid outcomes. A `tasks/get` response itself has
`resultType: "complete"`, with the current status and status-specific
fields: pending `inputRequests` if waiting, a complete tool result if
completed, or an error if failed. If waiting, `tasks/update` submits
keyed, validated `inputResponses` for that task. It does not create a
second task or make an incomplete result final.

Cancellation is a cooperative request to the worker. An acknowledgment
of `tasks/cancel` (a complete RPC) does not mean the task status is
already `cancelled`. If completion wins the race, the completed result
remains final; if the worker commits cancellation first, no later
completion resurrects the task. A compare-and-swap/transactional store
makes these lifecycle decisions atomic.

Memory stores hold records across independent RPCs until the process
ends. The SQLite adapters persist records across restarts. Neither
guarantees resumption of unfinished work, durable scheduling, once-only
effects or cluster availability. An application needing those properties
must supply a durable queue/recovery strategy, resource limits, worker
leases as appropriate and cleanup for expired tasks. Keep task identity
separate from transport request IDs, MRTR tokens and any operation
idempotency key. Respect task retention and access policy even after
completion.

The SDK Tasks adapters deliberately compensate for specific codec gaps
without changing the negotiated wire methods. TypeScript offers an
opt-in `TaskClient` over the official transport; Go's task-result
preservation adapters retain the standard alternate result. See the
four [SDK guides](../docs/INDEX.md#language-sdks) before assuming an
ordinary `callTool` API decodes a Tasks result.

## 5.3 Apps: two output tracks, one trusted binding

A reviewer can use a rich report table, while a model needs just a
bounded summary. MCP Apps links tools to `ui://` resources using
`_meta.ui.resourceUri`, with the extension negotiated by the host.
For example, a tool descriptor includes this metadata:

```json
{
  "ui": {
    "resourceUri": "ui://samples/report.html",
    "visibility": ["model", "app"]
  }
}
```

The resource is returned by `resources/read` with MIME type
`text/html;profile=mcp-app`. CSP belongs on the *resource* metadata,
not the tool. Use explicit allowlists of HTTPS origins, preferably empty
when no external connections, frames or resources are needed. The
profile rejects wildcard CSP origins. Check that the tool's UI reference
matches the actual resource before presenting it.

The model result is independent:

```json
{
  "resultType": "complete",
  "content": [{"type": "text", "text": "One sample record."}],
  "structuredContent": {"count": 1, "summary": "Sample report"}
}
```

Bound the independent summary, do not inline the HTML into model content,
and keep resource permissions in force. The library provides binding and
CSP validation helpers; a host must actually sandbox the renderer and
enforce interaction/origin policy. A UI button does not grant the
underlying tool permission or replace an application transaction check.
Offer an ordinary typed result to clients that do not support Apps.

In the [Python report example](../examples/python-apps-a2a/README.md),
a worker also makes a separate, synthetic A2A peer call. The MCP task ID
and the peer's A2A task ID belong to different protocols; only a validated
small aggregate crosses that application boundary. Do not forward UI
HTML, request metadata or credentials as a shortcut, and do not assume
local cancellation authorizes cancellation on another service.

## 5.4 Lab: exercise states, not simulated agreement

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py
nix develop --no-update-lock-file -c examples/rust-ops-mrtr-tasks/smoke.sh
nix develop --no-update-lock-file -c examples/python-apps-a2a/smoke.sh
```

The reference cases cover expired/unverified continuation claims,
wrong pending input, create-before-persist and task/cancel races, UI URI
binding, summary budgets and CSP. The Rust smoke design restarts the
server against the same temporary SQLite database to check a completed
record. The Python smoke retrieves both tracks and checks a local
peer artifact. All decisions and content in these tests are deterministic
synthetic inputs, not human consent or a usability measurement.

Use a timeline exercise: a report waits for input, the client disconnects,
and a replica restarts. Which identifier can the new client use? What
does the worker do with an already-recorded cancellation? Where will it
verify that the user's grant is still valid? Can the human renderer work
without putting report HTML in the prompt? The design is not complete
until those answers are explicit.

Those questions lead directly to the next chapter: verifying who and
what a client is trusting at each layer.

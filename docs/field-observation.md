# Field observation: bounded data, local evidence

Observe modern MCP calls without recording their payloads. Blitz v2
propagates W3C Trace Context across stateless requests (SEP-414) and
provides bounded MCP/GenAI OpenTelemetry adapters. Observation must
not change request semantics, authorize an operation, or introduce a
legacy handshake or session ID.

## Separate trace context from exported measurements

Use `traceparent`, `tracestate` and `baggage` in `params._meta` as
validated propagation carriers. Forward only to authorized recipients
under host policy. Do not export their contents as metric labels.
The shared
[telemetry schema](../spec/2026-07-28/observability.schema.json)
defines fixed enum dimensions for method, operation/tool category,
error and outcome. Unknown values map to `other` where defined.
Use numeric durations, counts and sizes to describe the exchange.

Never export credential/header values, tool arguments/results, resource
contents or URIs, unbounded method names, principal/request/task IDs,
exception text, continuation state or baggage. An exporter may have
other process instrumentation besides Blitz's sink; configure and test
those instrumentation scopes too. In particular, the Python SDK guide
explains how to keep upstream SDK transport instrumentation out of a
strictly bounded exporter. No module automatically enables global OTel
configuration or a remote collector.

## Local tools and data boundaries

[tools/README.md](../tools/README.md#observation-and-local-ab) documents:

- `tools/blitz_observe.py`: a local stdio wrapper forwarding stateless
  newline-delimited JSON-RPC bytes unchanged, with bounded in-flight
  correlation and sink validation. It emits closed enum categories,
  transport, protocol/result/error categories, arm, and numeric
  measurements, not raw RPC contents or free-form error text. HTTP
  applications can call its measurement builder on a completed
  exchange; it is not an HTTP proxy or network client.
- `tools/parse_transcripts.py`: local allowlisted extraction for the
  supported client formats. Use only explicitly selected, authorized
  local inputs; missing usage/task boundaries/correlation remain
  unknown. Do not export the underlying transcript. Inspect CLI help
  and parser tests for exact version/field coverage.
- `tools/insitu_ab.py`: local study-session assignment, persisted
  enrollment, deduplication and reporting, with an independent
  breach signal. `tools/decision_rule_insitu_v1.py` evaluates a
  separately prepared numeric session summary; it is not the paired
  task-study policy.
- `tools/scaffold_case.py`: starts a freshly authored synthetic
  replay case, never imports raw production traffic.

For a configured local stdio client, an observer command has the form
below (use only a known local synthetic fixture and a private output
path; replace the command with the intended fixture command):

```sh
python3 tools/blitz_observe.py wrap --output /tmp/blitz-observe-events.jsonl -- <stdio-server-command>
```

The command wraps the subprocess used by the client, not a standalone
traffic generator. HTTP integrations use their own SDK middleware
and application-completed-exchange telemetry path.

Optional A/B correlation `session_id` is a local pseudonym, not an
MCP session identifier or telemetry metric dimension. Independent
processes can join records only with a consistently provisioned
local `BLITZ_SESSION_SECRET` and reliable source correlation. A random
process-local key allows unjoined measurements. Explicit seed or
persisted enrollment across processes requires that shared secret;
otherwise the study assignment is not trustworthy. Keep the secret,
enrollment and measurements in the adopter's protected environment.
Historical v1 pseudonym schemes are not mixed into a new v2 study.

## Verify and interpret

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py
nix develop --no-update-lock-file -c python3 -m unittest discover -s tools -p 'test_*.py' -v
```

The shared trace/redaction cases and native sink tests use synthetic
values; the local observer/parser tests check filtering, bounded
behavior and unchanged forwarding. A configured deployment must also
verify its actual exporter/authorization/retention policy.

Measure request outcomes, bytes, call counts and durations without
assuming client-side delivery or agent success. Correlate only on
reliable local IDs; separate server work from model-facing payload
or progress. Coverage gaps matter: report missing usage, unsupported
clients/features, stream disconnects and absent task boundaries as
unknown rather than silently filling them. Context byte counts are not
provider token usage. Trace span context is not a credential.
Use the separate paired/in-situ rules in [evals](evals.md) for any
future authorized evidence study; neither raw measurement count nor a
small diagnostic comparison is a performance verdict.

Retain local minimized records only for an explicit authorized purpose
and bounded period; restrict access, rotate/delete files, and never
commit raw logs, real transcripts, credentials, private hostnames or
real measurements. To fix a regression publicly, reconstruct only the
invariant with newly authored synthetic data and verify it using the
contract/replay suite. Use the
[diagnose](../skills/blitz-diagnose/SKILL.md) and
[distill](../skills/blitz-distill/SKILL.md) workflows to record justified
conclusions. The [historical v0.1 observation docs](https://github.com/dravengarden/blitz-mcp/blob/release/v0.1/docs/field-observation.md)
describe different runtime metrics and are not v2 instructions.

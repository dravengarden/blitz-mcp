---
id: observation-and-ab-flywheel
title: "Chapter 7 — Observability (SEP-414), Deterministic Conformance & Multi-Paradigm Tradeoffs"
direction: decision-guide
confidence: provisional
sources:
  - spec/2026-07-28/observability.schema.json
  - conformance/observability/vectors.json
  - conformance/README.md
  - tools/README.md
  - benchmarks/README.md
  - benchmarks/run.py
  - benchmarks/datasets/report-review.json
  - benchmarks/datasets/client-matrix.json
  - eval/README.md
  - tools/decision_rule_ab_v1.py
  - tools/decision_rule_insitu_v1.py
  - eval/datasets/decision-rules/ab_v1.json
  - eval/datasets/decision-rules/insitu_v1.json
model_and_client: "No live model; four SDKs, reference checker, authored replay and hypothetical presentation models; illustrative client matrix"
workload_scope: "Bounded trace telemetry, protocol and behavior gates, synthetic report lookup/reduction, offline decision policy"
sample_size: "220 shared vectors including seven observability vectors; one five-arm synthetic report task; five benchmark regression tests; zero paid trials"
order_and_cache_control: "Fixed fixtures, canonical bytes, deterministic clocks and expected outputs; paired randomization and actual cache control required for live claims"
promotion_criteria: "Retain deterministic findings as provisional; require independent verified success and safety monitor, preregistered matched family trials, controlled caches and powered decision_rule_ab_v1 go for empirical recommendations"
---

# 7. Observability, deterministic conformance and multi-paradigm tradeoffs

An agent-facing surface is successful when users get correct results under
the intended permissions, at acceptable cost and latency. It is not
successful merely because the tool catalog is small. A compact surface
can cost extra turns; a richly typed tool may simplify one decision but
burden every subsequent request. Knowing how a surface behaves requires
measuring several layers, and each layer answers a different question.

## 7.1 Trace the call without exporting its contents

SEP-414 request metadata can carry W3C Trace Context using the standard
unprefixed keys in `params._meta`. A synthetic carrier alongside the
per-request version and capabilities is:

```json
{
  "io.modelcontextprotocol/protocolVersion": "2026-07-28",
  "io.modelcontextprotocol/clientCapabilities": {},
  "traceparent": "00-11111111111111111111111111111111-2222222222222222-01",
  "tracestate": "sample=trace-state",
  "baggage": "sample.region=test"
}
```

The supported version-00 carrier requires nonzero trace and parent span
IDs. Extract and validate only the trace-context keys; do not copy the
rest of request metadata into a tracing context. The server can propagate
a validated remote parent across host spans and downstream requests.
An incoming trace carrier is not authentication or a grant.

Trace propagation and telemetry *export* have distinct boundaries. Blitz
offers OpenTelemetry MCP/GenAI helpers with a fixed, small enum vocabulary
in [observability.schema.json](../spec/2026-07-28/observability.schema.json).
For example:

```json
{
  "mcp.method.name": "tools/call",
  "gen_ai.operation.name": "execute_tool",
  "gen_ai.tool.name": "lookup",
  "blitz.outcome": "ok"
}
```

Unknown method, tool or error labels fall into bounded categories rather
than become new metric dimensions. Export durations and counts separately
from attributes. Do not export arguments, results, resource URIs,
authorization IDs, continuation tokens, arbitrary backend errors,
trace IDs as metric labels, or trace baggage. Trace context may be
propagated to an authorized receiver without copying it into attributes.
For a strictly bounded sink, also configure any underlying SDK or HTTP
instrumentation; wrapping just the application handler does not make
every process-wide exporter safe (the Python SDK README documents this
distinction explicitly). Disable payload recording at other layers too.

There is a local stateless stdio observer and a separate local transcript
parser. They minimize measurements to a closed schema; no raw transcript
belongs in this repository. A local A/B correlation pseudonym is a study
identifier, not an MCP session ID. Use explicit data-selection,
retention and key policy in the adopter's environment, as described in
[Field observation](../docs/field-observation.md). Author a fresh synthetic
fixture for any published regression.

## 7.2 Build the cheapest trustworthy feedback loop

```mermaid
flowchart LR
    C["Schemas + shared vectors"]
    R["Synthetic replay + byte budgets"]
    I["Actual SDK loopback interop"]
    O["Optional official referee"]
    A["Future authorized powered A/B"]
    D["Reviewed knowledge entry"]
    C --> R --> I --> O
    O --> A --> D
    R --> D
```

Work upward only as necessary:

| Gate | What it actually establishes | What it cannot establish |
| --- | --- | --- |
| `tools/check_conformance.py` and language-native tests | Named wire shapes, positive/negative policies, exact fixture digests and tested module behavior | Complete upstream protocol, production auth or model performance |
| Synthetic byte meter and `eval/replay/runner.py --split dev` | Defined context model, exact selected calls/results and independent fixture contract/budget checks | Actual model choices, usage, latency or live backends |
| 4×4 cross-language interop and examples | Real pinned SDK requests over loopback | Arbitrary remote deployment or every host feature |
| Pinned official conformance referee | Outcomes of selected upstream requirements/scenarios when actually run | Certification by a dry run or by local reference fixtures |
| Future preregistered A/B | Effect size and verified success for the tested workload/client/model under a recorded policy | Universal ranking of presentation paradigms |

The reference checker reads local Draft 2020-12 schemas, resolves only
local references, checks semantic expected outcomes and canonical digests,
and prevents stable schema dependencies on experimental schemas. It
tests 220 vectors across nine suites. Actual language assertions use the
SDK public modules. Digest checks cover the full suite including expected
results and ordering, not just the input; a digest match alone cannot
substitute for checking behavior.

The [interop harness](../tools/README.md#cross-language-interoperability)
uses 16 stable HTTP client/server pairs and 13 supported stdio pairings
(Go's stdio helper currently self-spawns). It repeats ordered tool lists,
checks linked data, skill byte integrity, synthetic input, task lifecycle
and UI separation. Its named Skills-header coverage exception and preview
coverage limits are explicit. Separate wire probes are not pairs. An
unsupported pairing is not a silently passed test. Use the actual report
for pass/fail claims rather than infer a verdict from the intended matrix.

The
[official conformance wrapper](../tools/README.md#official-conformance-referee)
pins the upstream tool to `@modelcontextprotocol/conformance@0.2.0-alpha.12`
with released 2026-07-28 requirements. Its offline dry run proves invocation
plumbing, not the result of a protocol scenario. The synthetic fixture is
not an upstream everything-server. Keep the actual results, if run,
outside the repository and propagate a nonzero verdict instead of hiding
failures behind a baseline.

## 7.3 Five presentation paradigms, one workload

A surface comprises what the client presents to the model, not only what
an MCP server supports. A typed server can serve ordinary tools while a
client uses search or programmatic tool calling (PTC) to limit what the
model sees. Skills supply workflows, not an alternate executor. Optional
CodeAct can summarize fan-out through an independently secured runner;
Blitz v2 does not supply that sandbox.

Consider the authored report question in the
[benchmark harness](../benchmarks/README.md). It uses the same two
backend operations, 520 bytes of backend results, and a checked summary
in every arm. The deterministic context model reports:

| Arm | Context bytes | Prefix bytes | Interaction bytes | Assumption |
| --- | ---: | ---: | ---: | --- |
| Flat tools | 8,885 | 8,112 | 752 | Full ordered catalog and results |
| Client tool search | 2,061 | 295 | 1,745 | Query and selected descriptors loaded; separate provider-submitted catalog: 8,532 bytes |
| Client PTC (strict output schema) | 8,579 | 8,172 | 386 | Full catalog, programmatic reduction, reduced model result |
| Skills over MCP | 2,867 | 394 | 2,452 | Index/manifest, lazy workflow and selected descriptors |
| Optional CodeAct | 1,633 | 1,230 | 382 | Compact read-only runner description and declarative reduction plan |

These are canonical compact UTF-8 counts of a common abstract context
object. Prefix and interaction columns omit the enclosing JSON
overhead, so they need not sum to the total. The harness uses an explicitly
hypothetical four-bytes-per-token conversion. Actual model calls and
actual model tokens are both zero. It runs no generated code and
does not model a provider's tokenizer, cache billing or behavior.

Use the following decision guide as a set of hypotheses:

- **Flat typed tools**: start here for a small, stable surface, with
  predictable calls, small results and clients without loading features.
- **Client-native search/deferred loading**: consider when catalog
  selection dominates and the specific client actually supports it.
  Account for its search turn and loaded descriptor costs.
- **Client-native PTC**: consider large intermediate data or several
  backend calls where a program can reduce the results. Provide correct
  structured output schemas, check provider strict-mode constraints
  and maintain the same permissions and budgets on every operation.
- **Skills**: consider repeated domain workflows which should be
  discovered and loaded selectively, independent of the operation catalog.
  Budget manifest retrieval, actual instruction loads and additional turns.
- **Optional CodeAct**: consider only an already independently reviewed
  execution environment with a narrow, authorized read/reduction task.
  The optional benchmark arm is a declarative cost model, not such a
  runtime. Do not mix a historical sandbox with the released v2 default.

These modes can coexist. The crossover depends on catalog size, tool use,
fan-out, payload sizes, loading behavior, correctness and overhead per
model turn, not a universal threshold of tool count. Verify that
presentation changes preserve input/output contracts and authorization.
An extra model request can erase a small payload saving even when
network bytes decrease; distinguish turns from RPCs and backend calls.

The public [client matrix](../benchmarks/datasets/client-matrix.json)
covers Claude Code, Codex, Antigravity, VS Code Copilot and Cursor with
closed capability and behavior values. Every capability and behavior is
`unknown` in this illustrative fixture. Do not fill cells from product
names or protocol support inferred from a version. To make a claim about
a client, pin the client version, test the exact feature and loading
behavior, record evidence separately and distinguish opt-in from default
support.

## 7.4 What a future empirical decision would require

The useful denominator is verified success, not successful trials alone:

```text
all-trial tokens or spend per verified success =
    sum(usage or spend across ALL trials) / verified successes
```

Include rejected calls, retries, timeouts and unsuccessful attempts;
report the success rate and total usage as well. With zero successes the
ratio is undefined. Missing final usage must be reconciled or bounded
without pretending it is zero. Separate provider cache categories,
reasoning, loaded/resident context, calls, turns and wall time.

For a future explicitly authorized live study (none is part of this
build), preregister the workload families, baseline/candidate,
model/client versions, randomization within matched repeats, verified
cold/warm state, success non-inferiority margin, minimum efficiency gain,
power, spend limit and scheduled looks. Keep development and holdout
families independent; ensure each arm has identical permissions and
an independent verified outcome and safety monitor. Bootstrap contrasts
by independent task family, not by correlated tool calls. Abort on a
confirmed safety breach in either arm, regardless of performance.

The paired `tools/decision_rule_ab_v1.py` consumes independently computed
numeric intervals and a study record; it is a verdict function, not a
model runner or interval estimator. Hard floors are at least five
independent families, three matched repeats per family and power target
0.80, alongside randomized order, cache control, registered looks and
complete monitored evidence. These are minimum eligibility conditions,
not proof of sufficient achieved power. A one-family smoke is
`diagnostic`, not `go`; missing/inconsistent evidence is inconclusive.
The policy also requires all planned client/model cells and safety evidence.
Read its tests and [decision vectors](../eval/datasets/decision-rules/README.md)
for the exact criteria.

Everyday-session evaluation differs from paired tasks.
`tools/insitu_ab.py` assigns the arm at the local study session unit
and deduplicates reconnect/resume; `tools/decision_rule_insitu_v1.py` is
a separate policy with preregistered horizon, coverage and
sample-ratio-mismatch guards and separate observable success proxies.
Real tasks do not have the same ground truth as synthetic replay.
Do not pool them as matched repeats, substitute proxies for verified
success, or use an in-situ verdict to promote a knowledge entry under
the powered paired A/B rule.

## 7.5 Lab: compare and report responsibly

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 benchmarks/run.py --codeact
nix develop --no-update-lock-file -c python3 -m unittest discover -s benchmarks -v
nix develop --no-update-lock-file -c python3 eval/replay/runner.py --split dev
nix develop --no-update-lock-file -c python3 -m unittest discover -s tools -p 'test_*.py' -v
nix develop --no-update-lock-file -c python3 tools/run_interop_matrix.py
nix develop --no-update-lock-file -c python3 tools/run_official_conformance.py --dry-run
```

The final two commands test loopback pairs and print the pinned referee
invocation, respectively; they are not inference. Record exact
commands, revision, coverage and result category. Keep the observed
byte results distinct from the predicted effects and the unknown
client behavior. A failed check is useful evidence to fix a contract,
not a reason to promote the proposed surface. Use
[blitz-eval](../skills/blitz-eval/SKILL.md) and
[blitz-distill](../skills/blitz-distill/SKILL.md) for this workflow.

New protocol facilities could change the presentation costs and
state boundaries. The next chapter examines those proposals without
turning them into guarantees of released behavior.

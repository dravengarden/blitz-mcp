# Evals toolbox: contract first, evidence before performance claims

Blitz v2 verification is deterministic, synthetic and **zero-model-token**.
The goal is to establish correctness and coverage for the released
2026-07-28 profile and the separately gated 2027-03-30 projections,
then compare presentation choices with honest cost units. No paid
live-LLM benchmark, real transcript or real account is part of this
build. A real empirical study, if separately authorized in the future,
has an independent decision gate.

## Verification ladder

Run from the repository root using exact lockfiles and the pinned shell:

| Layer | Command inside the Nix shell | What it checks |
| --- | --- | --- |
| Shared contract | `python3 tools/check_conformance.py --skills-dir skills/` | Local Draft 2020-12 schemas, 220 positive/negative vectors, canonical suite digests, hygiene and generated skill manifests |
| Documentation | `python3 tools/check_knowledge.py` | Required metadata, extant source paths, skill references and hygiene |
| Checker tests | `python3 -m unittest discover -s conformance -v` | Offline checker behaviors/refusals |
| Native SDKs | [Language-specific commands](INDEX.md#language-sdks) | Actual SDK adapters, lint, typecheck and behavior |
| Presentation model | `python3 -m unittest discover -s benchmarks -v`; `python3 benchmarks/run.py --codeact` | Five hypothetical arms, exact context bytes, overflow and cache policies |
| Catalog meter | `python3 tools/measure_surface.py` | Ordered catalog, inclusive schema-byte budget, deterministic prefix and cache hints |
| Replay | `python3 eval/replay/runner.py --split dev` | Authored stateless calls, independent allowed-surface, schema and byte/call budget monitoring |
| Tool and eval regressions | `python3 -m unittest discover -s tools -p 'test_*.py' -v`; `python3 -m unittest discover -s eval -v` | Observer, parser, policy, interop wrapper, replay and historical P0 simulation |
| SDK interoperability | `python3 tools/run_interop_matrix.py` | Actual 4×4 loopback HTTP pairs and supported stdio pairs |
| Examples | `bash examples/verify.sh` | Four reference integrations and Registry templates |
| Official referee | `python3 tools/run_official_conformance.py --dry-run` | Offline invocation plumbing for pinned upstream conformance |

For example:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 benchmarks/run.py --codeact
nix develop --no-update-lock-file -c python3 eval/replay/runner.py --split dev
nix develop --no-update-lock-file -c python3 tools/run_interop_matrix.py
```

Read [the interop coverage notes](../tools/README.md) before reporting
results. The stable HTTP matrix exercises all 16 pairs; because Go
stdio self-spawns, only 13 stdio pairs are supported. There are
specific named Skills-header limits for TS/Rust clients against
Python HTTP. Per-server wire diagnostics and native suites complement
but do not replace client-pair tests. `--preview` adds explicitly
opted-in native tests in all four languages and the supported Go/Python
preview loopback pairings; these use draft projections rather than a
claim of full future SDK transport.

The [official conformance referee](../tools/README.md#official-conformance-referee)
uses the pinned `@modelcontextprotocol/conformance@0.2.0-alpha.12`
tool with released 2026-07-28 requirements. A dry run neither installs
nor starts the server or referee. The wrapper supports actual upstream
scenario runs against the local fixture; that fixture is not the
upstream everything-server. A nonzero real verdict is not hidden by
an expected-failure baseline. Keep optional artifacts outside git and
report precisely which scenarios ran, not "certified" based on local tests.

## What the benchmark measures

See [benchmarks/README.md](../benchmarks/README.md) and
[Chapter 7](../knowledge/observation-and-ab-flywheel.md). The authored
report task shares two backend calls/results and verified synthetic
summary across flat tools, client search, client PTC with strict output
schema, Skills and optional declarative CodeAct. Neither PTC nor CodeAct
executes generated code. The meter counts compact canonical UTF-8 JSON
in an abstract context and separately the provider-submitted deferred
catalog where relevant. Four bytes per hypothetical token is an
explicit modeling assumption, not measured provider usage or price.

Keep these units separate:

- Full catalog, input/output schema budget, resident and loaded prefix,
  initial and followed-resource context bytes.
- Backend calls and result bytes, MCP RPC requests and model requests.
- If a separate real study supplies them, actual model usage by provider
  category (uncached/cache read/cache write/output/reasoning without
  double counting), costs, wall time and verified success.

The public client matrix has five illustrative rows, with all
capabilities/behaviors unknown. Do not turn a hypothetical loading
policy into an observed product capability. The catalog meter's
stable prefix and the MCP TTL policy do not prove provider cache
hits. A smaller payload can cause a more expensive extra turn.

## Replay and contamination control

The [replay datasets](../eval/datasets/README.md) are authored
`case.json` files with synthetic provenance, released version,
independent family and dev/holdout split. The runner independently
checks the actual tool catalog, methods, arguments/results and
call/byte budgets against the intended contract. It replays fixtures,
not real backends or transcripts.

```sh
nix develop --no-update-lock-file -c python3 eval/replay/runner.py --split dev
# Separate, explicitly chosen evaluation only, never for tuning:
nix develop --no-update-lock-file -c python3 eval/replay/runner.py --split holdout --allow-holdout
```

A family cannot occur in both splits. Iterate on development cases,
evaluate a frozen candidate on a fresh or explicitly limited holdout,
and do not use holdout results as per-change tuning input. Use
`tools/scaffold_case.py` to author a fresh synthetic case rather than
copying a real incident into the repository. Review provenance and the
intended independent monitor.

## Future paired A/B, not a shipped live runner

For an independently authorized empirical comparison, preregister
baseline/candidate, versioned client/model cells, equal operations and
permissions, independent workload families, matched repeats, randomized
order, cache-state verification, budget, scheduled looks, power target
and success/efficiency margins. Assess success with an independent
grader and forbidden effects with an independent safety monitor,
not a model's final assertion or the absence of a final undesired state.
Stop on confirmed safety breach in either arm.

Report verified success rate and **total tokens or cost across all
trials divided by verified successes**, counting timeouts, refusals and
failures. A zero-success arm has undefined ratio; missing usage must
be reconciled or bounded, not counted as zero. Report call
correctness, retries, loading, model turns, wall time and scope
outcomes separately. Bootstrap paired intervals clustered by task family;
do not treat related operations as independent trials.

The standard-library [paired decision policy](../tools/decision_rule_ab_v1.py)
accepts an independently prepared numeric experiment summary. It does
not estimate the intervals or launch a model. Minimum design floors:
five independent families, three matched repeats per family, 0.80
power target, randomized order, controlled cache state and registered
looks, plus planned cells and valid monitored evidence. These are
necessary, not sufficient, for power. Confirmed breach gives
`halt_safety` regardless of sample; underpowered designs are
`diagnostic`. A genuine `go` on powered evidence is required for a
validated empirical knowledge claim. The authored
[decision-rule vectors](../eval/datasets/decision-rules/README.md) test
the policy, not an actual study.

## In-situ evaluation

Adopters may separately analyze authorized everyday agent sessions using
the local [field-observation tools](field-observation.md). Assign arms
at a local study session boundary and keep the assignment on reconnect;
this is not an MCP session. Use local correlation pseudonyms and
deduplicate resume/child work using reliable evidence.

`tools/insitu_ab.py` handles enrollment/reporting and safety signals.
The independent `tools/decision_rule_insitu_v1.py` policy has hard floors
on sessions per arm/cell, days and coverage, a preregistered horizon,
sample-ratio mismatch tests using enrollment probabilities, and
separate observable success proxies. It guards rare/zero-failure
proxy intervals rather than declaring zero risk from a small sample.
Report missing coverage, unsupported cells and each proxy distinctly.
No paired task-level ground truth exists in everyday sessions; do not
merge the proxies into verified success or pool the results as
matched repeats. An in-situ result is not the powered paired gate for
a validated knowledge entry.

Keep all study data, credentials, private measurements, enrollment
and transcripts in the adopter's protected environment. CI runs
only synthetic tests of the analyzers. See
[tools/README.md](../tools/README.md#observation-and-local-ab)
for actual CLI details.

## Historical evaluation

The retained [P0 harness](../eval/p0/README.md) simulates statistical
outcomes; no live adapter executes. The former v0.1 native runners,
measured calibration artifacts and CodeAct/legacy protocol smoke tests
were retired. Their documentation is on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).
Do not use them as v2 benchmark results or run their old commands
against the new library.

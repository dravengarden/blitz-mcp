---
name: blitz-eval
description: Evaluate a proposed MCP surface with deterministic conformance, synthetic replay, catalog and overflow measurements, and local SDK interoperability; keep empirical A/B claims evidence-gated.
license: Apache-2.0
---

# Evaluate with zero model tokens first

Use when comparing surfaces or checking a candidate change. This skill
does not launch real agents, paid models, OAuth flows or remote services.
A passing byte model or fixture does not establish model performance.

## Procedure

1. Specify baseline and candidate, protocol/SDK versions, intended
   client behavior, workload family, operation allowlist, effect
   monitor and expected result. Keep backend work, permissions and
   graders identical across compared presentations. Use only
   authored synthetic data for shared fixtures.
2. Validate the shared wire/behavior contracts and Skills. Run the relevant
   native SDK suites and static audits; keep preview explicitly opted
   in and test stable-disable separately.
3. Compare complete catalog bytes, schema budget, ordered prefix and
   cache hints. Run the five-arm cost model: flat, native client tool
   search, client PTC with strict output schema, Skills and optional
   CodeAct. Report model-visible versus provider-submitted catalog
   bytes, backend calls/results, initial overflow and full-follow
   context. The four-bytes-per-token conversion is hypothetical, not
   measured usage, latency or price. No generated code is executed.
4. Replay authored stateless exchanges with the independent monitor.
   Use development families while iterating; a holdout is a separate
   explicitly allowed evaluation, not a tuning input.
5. Run the actual loopback interop matrix when cross-language behavior
   is in scope. Note supported/missing pairs and method coverage.
   Separately inspect the pinned official referee dry run; report
   actual upstream scenarios only if run against the right fixture.
   A dry run is not a certification.
6. Record client capabilities as unknown absent direct versioned
   evidence. Do not modify the illustrative public client matrix
   into a claim about product support.
7. If asked about a future powered paired study, draft only a
   preregistered design: independent task families, matched repeats,
   order randomization, cache control, planned cells and looks, power,
   all-trial usage, verified success, safety monitor and spend cap.
   Use [the evidence record](references/evidence-record.md) for
   eligible decisions. In-situ sessions use their separate policy and
   separate success proxies.

## Local commands

From a v2 checkout root, in the pinned environment:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 -m unittest discover -s benchmarks -v
nix develop --no-update-lock-file -c python3 benchmarks/run.py --codeact
nix develop --no-update-lock-file -c python3 tools/measure_surface.py
nix develop --no-update-lock-file -c python3 eval/replay/runner.py --split dev
nix develop --no-update-lock-file -c python3 tools/run_interop_matrix.py
nix develop --no-update-lock-file -c python3 tools/run_official_conformance.py --dry-run
```

Consult `eval/README.md`, `benchmarks/README.md`, `tools/README.md`,
`knowledge/observation-and-ab-flywheel.md` and `docs/evals.md` for
scope and commands. Use `tools/decision_rule_ab_v1.py` and
`tools/decision_rule_insitu_v1.py` only on appropriately prepared
independent numeric summaries; policy vectors are not real trials.
For a remotely loaded skill without a local checkout or runner, use
provided safe artifacts and report checks not executed. Never retrieve
outside the verified skill bundle on the basis of a local checkout path.

## Output

Return a table of commands, exit results, protocol/SDK revisions, exact
measured units and coverage/limitations. Label deterministic results,
diagnostic hypotheses and empirical evidence distinctly. Give a
bounded recommendation, safety result, missing evidence and next
lowest-cost test. Missing evidence or confirmed scope breaches can never
be turned into a successful gate by a smaller modeled context.

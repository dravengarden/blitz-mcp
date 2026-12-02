---
id: observation-and-ab-flywheel
title: Zero-Leakage Field Observation, Replay Gates, and Session-Unit A/B Evaluation
direction: pattern
confidence: provisional
sources:
  - tools/blitz_observe.py
  - tools/parse_transcripts.py
  - tools/insitu_ab.py
  - tools/decision_rule_ab_v1.py
  - eval/native/ab_summary.py
  - eval/replay/runner.py
  - spec/vectors/decision/ab_v1.json
model_and_client: "Multi-harness local transcript parsers (Codex, Claude Code, Antigravity) and deterministic Rust/Python verification suites"
workload_scope: "Continuous production MCP telemetry, offline synthetic replay, paired calibration, and session-level in-situ A/B experiments"
sample_size: "Deterministic regression matrices (20 decision_ab_v1 vectors, 5 live wrap tests, 5 replay cases, 27 eval/native tests)"
order_and_cache_control: "Session-level deterministic randomization with resume deduplication and breach-first safety halting"
promotion_criteria: "Maintain as operational methodology; upgrade individual empirical surface claims to validated only via powered decision_rule_ab_v1 go runs"
---

# Zero-Leakage Field Observation, Replay Gates, and Session-Unit A/B Evaluation

## Summary

Improving MCP surfaces safely requires a **cheapest-first feedback loop**:
0-token wire & replay checks before live models, local bounded-enum telemetry
during everyday work, and statistically guarded two-arm A/B decisions that
never leak private data or promote underpowered smoke runs.

## The Four-Stage Flywheel

1. **Zero-Token Surface & Replay Gate (Seconds, $0)**:
   - Measure exact resident tool-list bytes across `DirectOnly`, `Hybrid`, and
     `CodeAct` with `python3 tools/measure_surface.py`.
   - Run synthetic trajectory replay against an independent `EffectMonitor` with
     strict dev/holdout separation (`python3 eval/replay/runner.py --split dev`).
2. **Bounded-Enum Field Observation (`tools/blitz_observe.py` & `tools/parse_transcripts.py`)**:
   - Wrap any stdio MCP server locally with `blitz_observe.py` to record method
     buckets, tool-family buckets, latency histograms, response byte buckets,
     and error codes — dropping raw arguments, paths, search terms, and
     free-form backend error text before writing JSONL.
   - Parse local Codex, Claude Code, and Antigravity transcripts strictly via an
     allowlisted schema (`parse_transcripts.py`), joined only on local opaque
     session IDs with resume deduplication.
   - Convert real production regressions into public tests **only** via freshly
     authored synthetic fixtures (`tools/scaffold_case.py`), never raw logs.
3. **Session-Unit In-Situ A/B (`tools/insitu_ab.py`)**:
   - Assign arms at **session creation** (never per-connection, which drifts on
     reconnect and violates MCP `2026-07-28` tool-list stability).
   - Scan every observed row for confirmed safety breaches first (`halt_safety`
     preempts any partial win), report success proxies separately, and analyze
     at the session cluster unit.
4. **Statistically Guarded Paired A/B (`eval/native/ab_summary.py` + `tools/decision_rule_ab_v1.py`)**:
   - Aggregate paired `eval/native/run.py` JSONLs with two-stage cluster
     bootstrap over independent task families and conservative floor/ceil CI
     rounding.
   - Enforce immutable policy floors (`>= 5` independent task families, `>= 3`
     matched repeats per family, `>= 0.80` power target, randomized order,
     explicit cache control, and mandatory safety-monitor evidence). Anything
     below floor is strictly labeled `diagnostic`, never `go`.

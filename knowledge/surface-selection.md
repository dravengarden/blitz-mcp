---
id: surface-selection
title: Choosing DirectOnly, Hybrid, or CodeAct MCP Surfaces
direction: decision-guide
confidence: provisional
sources:
  - eval/native/results/fs01-calibration.jsonl
  - eval/native/results/fs02-calibration.jsonl
  - eval/native/results/gh01-calibration.jsonl
  - eval/native/results/web01-calibration.jsonl
  - eval/datasets/fs-dev-01/case.json
  - https://developers.cloudflare.com/agents/model-context-protocol/code-mode/
model_and_client: "codex-cli 0.173.0 + gpt-6.2-sol (local calibrations); mixed frontier models in external single-step study"
workload_scope: "Compact 2-4 operation read/write surfaces (FS-01, FS-02, GH-01, WEB-01) and single-step lookup vs. fan-out read workloads"
sample_size: "1-3 paired repeats per local calibration case; zero-token replay wire measurements"
order_and_cache_control: "Local FS-01/FS-02/GH-01 paired with seeded order; WEB-01 live ablations mostly single-repeat fixed order (diagnostic only)"
promotion_criteria: "Powered >=5 independent task families x >=3 randomized cache-controlled repeats passing tools/decision_rule_ab_v1.py with verdict go"
---

# Choosing `DirectOnly`, `Hybrid`, or `CodeAct` MCP Surfaces

## Summary

Do **not** default to CodeAct for every MCP server. Blitz MCP provides three
composable presets (`SurfacePreset::DirectOnly`, `SurfacePreset::Hybrid`,
`SurfacePreset::CodeAct`) backed by the **same** strict ingress, grant, budget,
output-validation, and idempotency core.

## Decision Heuristics (Provisional)

| Surface Profile | Recommended Starting Preset | Why |
|---|---|---|
| `<= 8` operations, single-step or small-payload calls | `DirectOnly` (`BlitzService::direct_builder`) | Zero sandbox binaries/startup, minimal tool-list wire bytes (e.g. 662 B for 2-op FS vs. 1,644 B + 1–3 `help` turns for CodeAct), zero discovery turn tax. |
| Hot repeated single-step operations **plus** occasional multi-step fan-out/aggregation | `Hybrid` | Exposes 2–6 direct shortcuts for common paths while keeping `read` / `execute` available for joins, loops, and staged atomic transactions. |
| Large API catalogs (`>= 16` operations), heavy fan-out/joins, or large intermediate payloads | `CodeAct` | Keeps resident tool surface `<= 4 KiB` and folds N intermediate round-trips into one sandboxed program turn. |

## Empirical Basis & Caveats

1. **Small-surface overhead (`FS-01`, `FS-02`)**: On a 2-operation filesystem
   benchmark, stock flat tools completed in 4 model requests (54.7K–61.6K
   tokens) while canonical CodeAct Blitz took 7 model requests (93.8K–106.9K
   tokens, +57%–74%) primarily because 3 `help` calls added 3 extra LLM turns.
2. **Wire-size parity (`tools/measure_surface.py`)**:
   - `FS-01/FS-02` `DirectOnly`: 662 B (2 tools) vs. `CodeAct`: 1,644 B (1 tool + on-demand help).
   - `WEB-01` `DirectOnly`: 2,728 B (3 tools) vs. `CodeAct`: 4,294 B (3 tools + on-demand help).
3. **Scope caveat**: External single-step crossover interpolations (~16 tools)
   apply to single-step tool selection only. Chain, pagination, and fan-out
   workloads have no single universal tool-count threshold because intermediate
   payload size and loop count dominate. Measure with `tools/measure_surface.py`,
   `eval/replay/runner.py`, and paired/in-situ A/B (`eval/native/ab_summary.py`,
   `tools/insitu_ab.py`, `tools/decision_rule_ab_v1.py`) before committing to a
   surface.

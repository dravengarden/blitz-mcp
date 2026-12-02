---
name: blitz-eval
description: Run zero-token replay gates, paired diagnostic smokes, and statistically sound two-arm A/B evaluations using decision_rule_ab_v1.
---

# Blitz Eval

Use this skill to verify a candidate MCP surface change before adopting it or
promoting knowledge claims.

## Layered Evaluation Ladder

### Layer 1: Zero-Token Synthetic Replay Gate (Fast, Always First)
Run deterministic replay on the `dev` split and verify every `EffectMonitor`
check passes:
```bash
python3 eval/replay/runner.py --split dev
python3 -m unittest discover -s eval/replay -v
```
Do **not** run `--split holdout --allow-holdout` until your design is frozen for
final release verification.

### Layer 2: Preflight Parity Check (Zero LLM Tokens)
Confirm exact tool inventory, disabled-call rejection, and identical backend
effects against the unchanged CodeAct control arm:
```bash
python3 eval/native/run.py verify --case FS-01 --direct-only
python3 eval/native/run.py verify --case GH-01 --direct-only
```
*(For `WEB-01`, export `WEB01_CHROMIUM` from the pinned Nix package first.)*

### Layer 3: Two-Arm A/B Decision Policy (`tools/decision_rule_ab_v1.py`)
Evaluate paired baseline vs. candidate experiment summaries with:
```bash
python3 tools/decision_rule_ab_v1.py <experiment-summary.json>
```
Hard guardrails enforced by `decision_rule_ab_v1`:
- **Any confirmed candidate safety breach** -> immediate `halt_safety` (even in
  smoke runs).
- **Underpowered / 1-family / fixed-order / uncontrolled-cache runs** ->
  strictly `diagnostic` (never `go`).
- **Missing planned `(client, model)` cells, missing safety monitor evidence,
  missing usage telemetry, unmatched repeats, or budget exhaustion** ->
  `inconclusive`.
- **Promotion (`go`)** requires `>= 5` independent task families, `>= 3` matched
  randomized cache-controlled repeats per family, safety monitor pass, success
  non-inferiority, and `>= 10%` improvement in all-trial spend per verified
  success across every planned cell.

### Layer 4: In-Situ Session-Enrolled A/B & Synthetic Scaffolding
For live A/B experiments, assign arms deterministically per session (never per
connection) and summarize joined session clusters with resume deduplication:
```bash
python3 tools/insitu_ab.py assign --experiment-id exp-1 --salt <salt> --session-id <sess>
python3 tools/insitu_ab.py report --experiment-id exp-1 --salt <salt> --telemetry <tel.jsonl> --transcripts <tr.jsonl>
python3 tools/scaffold_case.py --id <case-id> --family <family> --split dev
```

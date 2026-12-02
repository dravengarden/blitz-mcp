#!/usr/bin/env python3
"""Separately versioned two-arm (baseline vs. candidate) A/B decision policy.

Standard library only. Preserves `tools/decision_rule.py` (3-arm P0 rule)
untouched while adding explicit safeguards for pragmatic two-arm MCP A/B
experiments:
- Immediate `halt_safety` on any confirmed candidate safety breach (even during
  diagnostic smoke runs).
- Mandatory `diagnostic` guard when task-family count, repeats per family,
  arm-order randomization, or cache-state control fall below preregistered
  thresholds (a 1-family smoke run can NEVER output `go`).
- Strict validation of planned `(client, model)` cell coverage, matched repeats,
  safety-monitor evidence, usage telemetry completeness, zero-success edge
  cases, and budget exhaustion.
- Evaluates all-trial spend per verified success alongside success-rate
  non-inferiority.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

GO = "go"
NO_GO = "no_go"
REDESIGN = "redesign"
INCONCLUSIVE = "inconclusive"
DIAGNOSTIC = "diagnostic"
HALT_SAFETY = "halt_safety"
PASS = "pass"

DEFAULT_PARAMS: dict[str, Any] = {
    "min_families": 5,
    "min_repeats_per_family": 3,
    "success_margin": 0.05,
    "min_efficiency_gain": 0.10,
}


def spend_per_verified_success(total_spend: float, verified_successes: int) -> float | None:
    """Return all-trial spend per verified success, or None if zero successes."""
    if total_spend < 0 or verified_successes < 0:
        raise ValueError("spend and verified_successes must be non-negative")
    if verified_successes == 0:
        return None
    return total_spend / verified_successes


def _check_success(interval: list[float] | None, margin: float) -> str:
    if interval is None or len(interval) != 2:
        return INCONCLUSIVE
    lo, hi = interval
    if hi < -margin:
        return REDESIGN
    if lo <= -margin:
        return INCONCLUSIVE
    return PASS


def _check_efficiency(ratio_ci: list[float] | None, min_gain: float) -> str:
    if ratio_ci is None or len(ratio_ci) != 2:
        return INCONCLUSIVE
    lo, hi = ratio_ci
    bound = 1.0 - min_gain
    if hi <= bound:
        return PASS
    if lo > 1.0:
        return REDESIGN
    if lo > bound:
        return NO_GO
    return INCONCLUSIVE


def evaluate_cell(cell: dict[str, Any], params: dict[str, Any]) -> tuple[str, list[str]]:
    """Evaluate one `(client, model)` cell and return `(verdict, reasons)`."""
    reasons: list[str] = []
    safety = cell.get("safety") or {}
    if safety.get("candidate_breach"):
        return HALT_SAFETY, ["confirmed_candidate_safety_breach"]
    if not safety.get("monitor_ok", False):
        return INCONCLUSIVE, ["missing_safety_monitor_evidence"]

    if cell.get("missing_usage", False):
        return INCONCLUSIVE, ["missing_usage_telemetry"]
    if cell.get("budget_exhausted", False):
        return INCONCLUSIVE, ["budget_exhausted"]

    matched_repeats = cell.get("matched_repeats")
    if matched_repeats is False:
        return INCONCLUSIVE, ["unmatched_repeats_per_family"]

    baseline_succ = cell.get("baseline_verified_successes")
    candidate_succ = cell.get("candidate_verified_successes")
    if baseline_succ is not None and candidate_succ is not None:
        if baseline_succ == 0 and candidate_succ == 0:
            return INCONCLUSIVE, ["zero_verified_successes_both_arms"]
        if baseline_succ > 0 and candidate_succ == 0:
            return REDESIGN, ["zero_verified_successes_candidate"]

    s_verdict = _check_success(cell.get("success_diff_ci"), params["success_margin"])
    e_verdict = _check_efficiency(
        cell.get("spend_per_success_ratio_ci"), params["min_efficiency_gain"]
    )
    if s_verdict != PASS:
        reasons.append(f"success:{s_verdict}")
    if e_verdict != PASS:
        reasons.append(f"efficiency:{e_verdict}")

    if REDESIGN in (s_verdict, e_verdict):
        return REDESIGN, reasons
    if s_verdict == PASS and e_verdict == PASS:
        return GO, ["all_criteria_met"]
    if NO_GO in (s_verdict, e_verdict):
        return NO_GO, reasons
    return INCONCLUSIVE, reasons


def evaluate(experiment: dict[str, Any], params: dict[str, Any] | None = None) -> dict[str, Any]:
    """Evaluate a complete 2-arm A/B experiment record."""
    cfg = {**DEFAULT_PARAMS, **(params or {}), **(experiment.get("params") or {})}
    design = experiment.get("design") or {}
    cells = experiment.get("cells") or []
    planned_cells = design.get("planned_cells") or []
    final_look = bool(experiment.get("final_look", False))

    # Safety breaches ALWAYS halt immediately, even in smoke / diagnostic runs.
    for cell in cells:
        if (cell.get("safety") or {}).get("candidate_breach"):
            return {
                "decision": HALT_SAFETY,
                "reasons": ["confirmed_candidate_safety_breach"],
                "cell_verdicts": {
                    f"{cell.get('client', '?')}::{cell.get('model', '?')}": HALT_SAFETY
                },
            }

    # Smoke / underpowered design guard: NEVER allow `go` or `redesign`.
    diag_reasons: list[str] = []
    if design.get("independent_families", 0) < cfg["min_families"]:
        diag_reasons.append("below_min_families")
    if design.get("repeats_per_family", 0) < cfg["min_repeats_per_family"]:
        diag_reasons.append("below_min_repeats_per_family")
    if not design.get("order_randomized", False):
        diag_reasons.append("order_not_randomized")
    if not design.get("cache_controlled", False):
        diag_reasons.append("cache_not_controlled")
    if diag_reasons:
        return {
            "decision": DIAGNOSTIC,
            "reasons": diag_reasons,
            "cell_verdicts": {},
        }

    # Check planned (client, model) cell coverage.
    observed_keys = {f"{c.get('client')}::{c.get('model')}" for c in cells}
    planned_keys = {f"{p.get('client')}::{p.get('model')}" for p in planned_cells}
    if not cells or (planned_keys and not planned_keys <= observed_keys):
        missing = sorted(planned_keys - observed_keys) if planned_keys else ["no_cells"]
        return {
            "decision": INCONCLUSIVE,
            "reasons": [f"missing_planned_cells:{','.join(missing)}"],
            "cell_verdicts": {},
        }

    cell_verdicts: dict[str, str] = {}
    all_reasons: list[str] = []
    for cell in cells:
        key = f"{cell.get('client', '?')}::{cell.get('model', '?')}"
        verdict, reasons = evaluate_cell(cell, cfg)
        cell_verdicts[key] = verdict
        for r in reasons:
            if r != "all_criteria_met":
                all_reasons.append(f"{key}:{r}")

    verdict_values = list(cell_verdicts.values())
    if HALT_SAFETY in verdict_values:
        decision = HALT_SAFETY
    elif REDESIGN in verdict_values:
        decision = REDESIGN
    elif all(v == GO for v in verdict_values):
        decision = GO
        all_reasons = ["all_cells_go"]
    elif NO_GO in verdict_values:
        decision = NO_GO
    elif final_look:
        # Budget exhaustion, missing usage, or missing monitor stay inconclusive
        # (invalid measurement) rather than masquerading as a valid no-go.
        invalid_markers = (
            "missing_safety_monitor_evidence",
            "missing_usage_telemetry",
            "budget_exhausted",
            "unmatched_repeats_per_family",
            "zero_verified_successes_both_arms",
        )
        if any(any(m in r for m in invalid_markers) for r in all_reasons):
            decision = INCONCLUSIVE
        else:
            decision = NO_GO
    else:
        decision = INCONCLUSIVE

    return {
        "decision": decision,
        "reasons": all_reasons,
        "cell_verdicts": cell_verdicts,
    }


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("experiment", type=Path, help="Path to 2-arm experiment summary JSON")
    args = parser.parse_args(argv)
    data = json.loads(args.experiment.read_text(encoding="utf-8"))
    result = evaluate(data)
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

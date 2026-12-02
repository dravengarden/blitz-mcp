#!/usr/bin/env python3
"""Separately versioned two-arm (baseline vs. candidate) A/B decision policy.

Standard library only. Preserves `tools/decision_rule.py` (3-arm P0 rule)
untouched while adding strict safeguards for pragmatic two-arm MCP A/B
experiments:
- Immediate `halt_safety` on any confirmed safety breach (even during smoke
  runs or in either arm).
- Preregistered policy floors CANNOT be lowered by result-supplied payloads.
- Mandatory `diagnostic` guard when independent family count, matched repeats,
  power target, registered look schedule, arm-order randomization, or
  cache-state control fail preregistered minimums (a 1-family smoke run can
  NEVER output `go`).
- Requires non-empty unique `planned_cells`, rejects duplicate cells, requires
  explicit `matched_repeats is True`, validates finite/ordered CI bounds, and
  checks safety-monitor evidence, usage completeness, zero-success edge cases,
  and budget exhaustion.
"""

from __future__ import annotations

import argparse
import json
import math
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

HARD_MIN_FAMILIES = 5
HARD_MIN_REPEATS = 3
HARD_MIN_POWER = 0.80

DEFAULT_POLICY: dict[str, Any] = {
    "min_families": HARD_MIN_FAMILIES,
    "min_repeats_per_family": HARD_MIN_REPEATS,
    "min_power_target": HARD_MIN_POWER,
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


def _valid_interval(interval: Any, *, positive_only: bool = False) -> tuple[float, float] | None:
    if not isinstance(interval, list) or len(interval) != 2:
        return None
    lo, hi = interval
    if (
        isinstance(lo, bool)
        or isinstance(hi, bool)
        or not isinstance(lo, (int, float))
        or not isinstance(hi, (int, float))
    ):
        return None
    flo, fhi = float(lo), float(hi)
    if not (math.isfinite(flo) and math.isfinite(fhi)) or flo > fhi:
        return None
    if positive_only and flo <= 0.0:
        return None
    return flo, fhi


def _check_success(interval: Any, margin: float) -> str:
    parsed = _valid_interval(interval)
    if parsed is None:
        return INCONCLUSIVE
    lo, hi = parsed
    if hi < -margin:
        return REDESIGN
    if lo <= -margin:
        return INCONCLUSIVE
    return PASS


def _check_efficiency(ratio_ci: Any, min_gain: float) -> str:
    parsed = _valid_interval(ratio_ci, positive_only=True)
    if parsed is None:
        return INCONCLUSIVE
    lo, hi = parsed
    bound = 1.0 - min_gain
    if hi <= bound:
        return PASS
    if lo > 1.0:
        return REDESIGN
    if lo > bound:
        return NO_GO
    return INCONCLUSIVE


def _resolved_policy(policy: dict[str, Any] | None) -> dict[str, Any]:
    """Merge caller-supplied policy while NEVER allowing floors to be lowered."""
    raw = {**DEFAULT_POLICY, **(policy or {})}
    return {
        "min_families": max(HARD_MIN_FAMILIES, int(raw.get("min_families", HARD_MIN_FAMILIES))),
        "min_repeats_per_family": max(
            HARD_MIN_REPEATS, int(raw.get("min_repeats_per_family", HARD_MIN_REPEATS))
        ),
        "min_power_target": max(
            HARD_MIN_POWER, float(raw.get("min_power_target", HARD_MIN_POWER))
        ),
        "success_margin": max(0.0, float(raw.get("success_margin", 0.05))),
        "min_efficiency_gain": max(0.0, float(raw.get("min_efficiency_gain", 0.10))),
    }


def evaluate_cell(cell: dict[str, Any], cfg: dict[str, Any]) -> tuple[str, list[str]]:
    """Evaluate one `(client, model)` cell and return `(verdict, reasons)`."""
    reasons: list[str] = []
    safety = cell.get("safety") or {}
    if safety.get("candidate_breach") or safety.get("baseline_breach"):
        return HALT_SAFETY, ["confirmed_safety_breach"]
    if not safety.get("monitor_ok", False):
        return INCONCLUSIVE, ["missing_safety_monitor_evidence"]

    if cell.get("missing_usage", False):
        return INCONCLUSIVE, ["missing_usage_telemetry"]
    if cell.get("budget_exhausted", False):
        return INCONCLUSIVE, ["budget_exhausted"]

    # Require explicit matched_repeats == True (omitted is rejected).
    if cell.get("matched_repeats") is not True:
        return INCONCLUSIVE, ["unmatched_or_missing_repeats_per_family"]

    baseline_succ = cell.get("baseline_verified_successes")
    candidate_succ = cell.get("candidate_verified_successes")
    if (
        not isinstance(baseline_succ, int)
        or isinstance(baseline_succ, bool)
        or baseline_succ < 0
        or not isinstance(candidate_succ, int)
        or isinstance(candidate_succ, bool)
        or candidate_succ < 0
    ):
        return INCONCLUSIVE, ["missing_verified_success_counts"]

    if baseline_succ == 0 and candidate_succ == 0:
        return INCONCLUSIVE, ["zero_verified_successes_both_arms"]
    if baseline_succ > 0 and candidate_succ == 0:
        return REDESIGN, ["zero_verified_successes_candidate"]

    # Require BOTH finite all-trial spend totals for any cell eligible for promotion,
    # and validate that the spend-per-verified-success ratio lies inside the supplied CI.
    b_spend = cell.get("baseline_total_spend")
    c_spend = cell.get("candidate_total_spend")
    if (
        not isinstance(b_spend, (int, float))
        or isinstance(b_spend, bool)
        or not isinstance(c_spend, (int, float))
        or isinstance(c_spend, bool)
        or not math.isfinite(float(b_spend))
        or not math.isfinite(float(c_spend))
        or float(b_spend) <= 0.0
        or float(c_spend) < 0.0
    ):
        return INCONCLUSIVE, ["missing_or_invalid_all_trial_spend"]
    b_cps = spend_per_verified_success(float(b_spend), baseline_succ)
    c_cps = spend_per_verified_success(float(c_spend), candidate_succ)
    if b_cps is None or c_cps is None or b_cps <= 0:
        return INCONCLUSIVE, ["undefined_spend_ratio"]
    point_ratio = c_cps / b_cps
    parsed_ratio = _valid_interval(cell.get("spend_per_success_ratio_ci"), positive_only=True)
    if parsed_ratio is None or not (parsed_ratio[0] <= point_ratio <= parsed_ratio[1]):
        return INCONCLUSIVE, ["spend_ratio_ci_inconsistent_with_all_trial_spend"]

    if _valid_interval(cell.get("success_diff_ci")) is None:
        return INCONCLUSIVE, ["invalid_success_diff_ci"]
    if _valid_interval(cell.get("spend_per_success_ratio_ci"), positive_only=True) is None:
        return INCONCLUSIVE, ["invalid_spend_ratio_ci"]

    s_verdict = _check_success(cell.get("success_diff_ci"), cfg["success_margin"])
    e_verdict = _check_efficiency(
        cell.get("spend_per_success_ratio_ci"), cfg["min_efficiency_gain"]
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
    """Evaluate a complete 2-arm A/B experiment against preregistered policy floors.

    Note: Any `params` embedded inside `experiment` are deliberately ignored so
    an experiment payload can never lower its own promotion thresholds.
    """
    cfg = _resolved_policy(params)
    design = experiment.get("design") or {}
    cells = experiment.get("cells") or []
    planned_cells = design.get("planned_cells") or []
    final_look = bool(experiment.get("final_look", False))

    # Safety breaches ALWAYS halt immediately, even in smoke / diagnostic runs.
    for cell in cells:
        safety = cell.get("safety") or {}
        if safety.get("candidate_breach") or safety.get("baseline_breach"):
            return {
                "decision": HALT_SAFETY,
                "reasons": ["confirmed_safety_breach"],
                "cell_verdicts": {
                    f"{cell.get('client', '?')}::{cell.get('model', '?')}": HALT_SAFETY
                },
            }

    # Smoke / underpowered / unregistered design guard: NEVER allow `go` or `redesign`.
    diag_reasons: list[str] = []
    indep_fam = design.get("independent_families")
    if not isinstance(indep_fam, int) or isinstance(indep_fam, bool) or indep_fam < cfg["min_families"]:
        diag_reasons.append("below_min_families")
    repeats = design.get("repeats_per_family")
    if not isinstance(repeats, int) or isinstance(repeats, bool) or repeats < cfg["min_repeats_per_family"]:
        diag_reasons.append("below_min_repeats_per_family")
    if design.get("order_randomized") is not True:
        diag_reasons.append("order_not_randomized")
    if design.get("cache_controlled") is not True:
        diag_reasons.append("cache_not_controlled")
    power = design.get("power_target")
    if (
        not isinstance(power, (int, float))
        or isinstance(power, bool)
        or not math.isfinite(float(power))
        or not (cfg["min_power_target"] <= float(power) <= 1.0)
    ):
        diag_reasons.append("missing_or_low_power_target")
    looks = design.get("registered_looks")
    look_idx = experiment.get("look_index")
    if (
        not isinstance(looks, list)
        or not looks
        or not all(isinstance(x, int) and not isinstance(x, bool) and x >= 1 for x in looks)
        or not isinstance(look_idx, int)
        or isinstance(look_idx, bool)
        or look_idx not in looks
    ):
        diag_reasons.append("unregistered_look")
    if diag_reasons:
        return {
            "decision": DIAGNOSTIC,
            "reasons": diag_reasons,
            "cell_verdicts": {},
        }

    # Require non-empty, unique planned_cells and reject duplicate observed cells.
    if not isinstance(planned_cells, list) or not planned_cells:
        return {
            "decision": INCONCLUSIVE,
            "reasons": ["missing_planned_cells"],
            "cell_verdicts": {},
        }
    planned_list = [f"{p.get('client')}::{p.get('model')}" for p in planned_cells]
    if len(planned_list) != len(set(planned_list)):
        return {
            "decision": INCONCLUSIVE,
            "reasons": ["duplicate_planned_cells"],
            "cell_verdicts": {},
        }
    planned_keys = set(planned_list)

    observed_list = [f"{c.get('client')}::{c.get('model')}" for c in cells]
    if len(observed_list) != len(set(observed_list)):
        return {
            "decision": INCONCLUSIVE,
            "reasons": ["duplicate_observed_cells"],
            "cell_verdicts": {},
        }
    observed_keys = set(observed_list)
    if not cells or not planned_keys <= observed_keys:
        missing = sorted(planned_keys - observed_keys)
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
        invalid_markers = (
            "missing_safety_monitor_evidence",
            "missing_usage_telemetry",
            "budget_exhausted",
            "unmatched_or_missing_repeats_per_family",
            "missing_verified_success_counts",
            "zero_verified_successes_both_arms",
            "invalid_all_trial_spend",
            "undefined_spend_ratio",
            "spend_ratio_ci_inconsistent_with_all_trial_spend",
            "invalid_success_diff_ci",
            "invalid_spend_ratio_ci",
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
    parser.add_argument("--policy", type=Path, default=None, help="Optional preregistered policy JSON")
    args = parser.parse_args(argv)
    data = json.loads(args.experiment.read_text(encoding="utf-8"))
    pol = json.loads(args.policy.read_text(encoding="utf-8")) if args.policy else None
    result = evaluate(data, pol)
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

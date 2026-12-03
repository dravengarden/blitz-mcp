#!/usr/bin/env python3
"""Separately versioned live in-situ session A/B decision policy (`decision_rule_insitu_v1`).

Standard library only. Designed specifically for unmatched, everyday randomized
agent sessions, complementary to offline paired `tools/decision_rule_ab_v1.py`:
- Instantaneous `halt_safety` on any confirmed safety breach (including debug/fork
  breaches), overriding sample floors, SRM, and exploratory guards.
- Strictly blocks `go` on exploratory slices (`mode != "preregistered"`).
- Enforces immutable hard floors on randomized sessions/arm, per-cell sessions,
  elapsed days, preregistered horizon, and telemetry coverage/loss.
- Cohort-stratified Pearson chi-square SRM test per experiment revision using
  persisted assignment probabilities (`weights_bps`).
- Exact Clopper-Pearson one-sided upper bound for rare/zero-failure binary events
  so 0/25 failures never masquerades as a zero-width `[0, 0]` confidence interval.
- Requires one preregistered primary contrast and separate observable success
  proxies (never blended into one opaque score).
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

HARD_MIN_SESSIONS_PER_ARM = 20
HARD_MIN_SESSIONS_PER_CELL_ARM = 10
HARD_MIN_DAYS = 3.0
HARD_MIN_COVERAGE = 0.95
HARD_SRM_ALPHA = 0.001
HARD_NON_INFERIORITY_MARGIN = 0.05
HARD_MIN_EFFICIENCY_GAIN = 0.10

DEFAULT_POLICY: dict[str, Any] = {
    "min_sessions_per_arm": HARD_MIN_SESSIONS_PER_ARM,
    "min_sessions_per_cell_arm": HARD_MIN_SESSIONS_PER_CELL_ARM,
    "min_days": HARD_MIN_DAYS,
    "min_coverage": HARD_MIN_COVERAGE,
    "srm_alpha": HARD_SRM_ALPHA,
    "non_inferiority_margin": HARD_NON_INFERIORITY_MARGIN,
    "min_efficiency_gain": HARD_MIN_EFFICIENCY_GAIN,
}


def _finite_float(val: Any) -> float | None:
    if isinstance(val, bool) or not isinstance(val, (int, float)):
        return None
    try:
        f = float(val)
    except (OverflowError, ValueError):
        return None
    return f if math.isfinite(f) else None


def _nonneg_int(val: Any) -> int | None:
    if isinstance(val, bool) or not isinstance(val, int) or val < 0:
        return None
    return val


def _valid_interval(interval: Any, *, positive_only: bool = False) -> tuple[float, float] | None:
    if not isinstance(interval, list) or len(interval) != 2:
        return None
    lo = _finite_float(interval[0])
    hi = _finite_float(interval[1])
    if lo is None or hi is None or lo > hi:
        return None
    if positive_only and lo <= 0.0:
        return None
    return lo, hi


def _binom_cdf(k: int, n: int, p: float) -> float:
    """Exact P(X <= k) for X ~ Binomial(n, p) in log space for stability."""
    if k < 0:
        return 0.0
    if k >= n:
        return 1.0
    if p <= 0.0:
        return 1.0
    if p >= 1.0:
        return 0.0
    total = 0.0
    log_p = math.log(p)
    log_q = math.log1p(-p)
    log_n_fact = math.lgamma(n + 1)
    for i in range(k + 1):
        log_term = (
            log_n_fact
            - math.lgamma(i + 1)
            - math.lgamma(n - i + 1)
            + i * log_p
            + (n - i) * log_q
        )
        total += math.exp(log_term)
    return min(1.0, total)


def clopper_pearson_upper(failures: int, total: int, alpha: float = 0.05) -> float:
    """Exact one-sided (1 - alpha) Clopper-Pearson upper bound on failure probability."""
    if total <= 0:
        return 1.0
    if failures >= total:
        return 1.0
    if failures <= 0:
        return 1.0 - (alpha ** (1.0 / total))
    lo, hi = failures / total, 1.0
    for _ in range(60):
        mid = 0.5 * (lo + hi)
        if _binom_cdf(failures, total, mid) > alpha:
            lo = mid
        else:
            hi = mid
    return hi


def srm_pvalue_two_arm(
    obs_control: int, obs_treatment: int, weight_control_bps: int, weight_treatment_bps: int
) -> float | None:
    """Exact 1-df Pearson chi-square p-value for a two-arm revision cohort."""
    total_obs = obs_control + obs_treatment
    total_w = weight_control_bps + weight_treatment_bps
    if total_obs <= 0 or total_w <= 0 or weight_control_bps <= 0 or weight_treatment_bps <= 0:
        return None
    exp_c = total_obs * (weight_control_bps / total_w)
    exp_t = total_obs * (weight_treatment_bps / total_w)
    chi2 = ((obs_control - exp_c) ** 2) / exp_c + ((obs_treatment - exp_t) ** 2) / exp_t
    return math.erfc(math.sqrt(chi2 / 2.0))


def _resolved_policy(policy: dict[str, Any] | None) -> dict[str, Any]:
    """Merge policy without EVER lowering immutable safety/statistical floors."""
    raw = {**DEFAULT_POLICY, **(policy or {})}
    return {
        "min_sessions_per_arm": max(
            HARD_MIN_SESSIONS_PER_ARM,
            int(raw.get("min_sessions_per_arm", HARD_MIN_SESSIONS_PER_ARM)),
        ),
        "min_sessions_per_cell_arm": max(
            HARD_MIN_SESSIONS_PER_CELL_ARM,
            int(raw.get("min_sessions_per_cell_arm", HARD_MIN_SESSIONS_PER_CELL_ARM)),
        ),
        "min_days": max(HARD_MIN_DAYS, float(raw.get("min_days", HARD_MIN_DAYS))),
        "min_coverage": max(HARD_MIN_COVERAGE, float(raw.get("min_coverage", HARD_MIN_COVERAGE))),
        "srm_alpha": max(HARD_SRM_ALPHA, float(raw.get("srm_alpha", HARD_SRM_ALPHA))),
        "non_inferiority_margin": max(
            0.0, float(raw.get("non_inferiority_margin", HARD_NON_INFERIORITY_MARGIN))
        ),
        "min_efficiency_gain": max(
            0.0, float(raw.get("min_efficiency_gain", HARD_MIN_EFFICIENCY_GAIN))
        ),
    }


def _check_non_inferiority(interval: Any, margin: float) -> str:
    parsed = _valid_interval(interval)
    if parsed is None:
        return INCONCLUSIVE
    lo, hi = parsed
    if hi < -margin:
        return REDESIGN
    if lo <= -margin:
        return INCONCLUSIVE
    return PASS


def _check_primary_ratio(ratio_ci: Any, direction: str, min_gain: float) -> str:
    parsed = _valid_interval(ratio_ci, positive_only=True)
    if parsed is None:
        return INCONCLUSIVE
    lo, hi = parsed
    if direction == "lower_is_better":
        bound = 1.0 - min_gain
        if hi <= bound:
            return PASS
        if lo > 1.0:
            return REDESIGN
        if lo > bound:
            return NO_GO
        return INCONCLUSIVE
    if direction == "higher_is_better":
        bound = 1.0 + min_gain
        if lo >= bound:
            return PASS
        if hi < 1.0:
            return REDESIGN
        if hi < bound:
            return NO_GO
        return INCONCLUSIVE
    return INCONCLUSIVE


def evaluate_cell(
    cell: dict[str, Any], primary_direction: str, cfg: dict[str, Any]
) -> tuple[str, list[str]]:
    reasons: list[str] = []
    safety = cell.get("safety") or {}
    if safety.get("confirmed_breach"):
        return HALT_SAFETY, ["confirmed_safety_breach"]

    a_ctrl = _nonneg_int(cell.get("assigned_control"))
    a_treat = _nonneg_int(cell.get("assigned_treatment"))
    e_ctrl = _nonneg_int(cell.get("exposed_control"))
    e_treat = _nonneg_int(cell.get("exposed_treatment"))
    if (
        a_ctrl is None
        or a_treat is None
        or e_ctrl is None
        or e_treat is None
        or e_ctrl > a_ctrl
        or e_treat > a_treat
    ):
        return INCONCLUSIVE, ["invalid_assignment_or_exposure_counts"]
    if e_ctrl == 0 or e_treat == 0:
        return INCONCLUSIVE, ["zero_exposed_sessions"]

    cov_c = _finite_float(cell.get("coverage_control"))
    cov_t = _finite_float(cell.get("coverage_treatment"))
    if (
        cov_c is None
        or cov_t is None
        or cov_c < cfg["min_coverage"]
        or cov_t < cfg["min_coverage"]
        or cell.get("facts_loss_detected") is True
    ):
        return INCONCLUSIVE, ["incomplete_cell_telemetry_coverage"]

    # Validate separate observable success proxies (never blended).
    proxies = cell.get("success_proxies")
    if not isinstance(proxies, dict) or not proxies:
        return INCONCLUSIVE, ["missing_success_proxies"]
    proxy_verdicts: list[str] = []
    for name, pdata in sorted(proxies.items()):
        if not isinstance(pdata, dict) or pdata.get("status") == "unknown":
            return INCONCLUSIVE, [f"unknown_proxy:{name}"]
        pv = _check_non_inferiority(pdata.get("diff_ci"), cfg["non_inferiority_margin"])
        # Rare-event zero-failure optimism guard: if treatment observed 0 failures
        # in N sessions, verify Clopper-Pearson upper bound does not exceed margin
        # when caller supplies a degenerate [0, 0] CI.
        treat_fail = _nonneg_int(pdata.get("treatment_failures"))
        treat_n = _nonneg_int(pdata.get("treatment_n"))
        if treat_fail == 0 and treat_n is not None and treat_n > 0:
            upper = clopper_pearson_upper(0, treat_n, alpha=0.05)
            parsed = _valid_interval(pdata.get("diff_ci"))
            if parsed is not None and parsed[0] == 0.0 and parsed[1] == 0.0 and upper > cfg["non_inferiority_margin"]:
                pv = INCONCLUSIVE
                reasons.append(f"proxy_rare_event_underpowered:{name}:{upper:.4f}")
        if pv != PASS:
            reasons.append(f"proxy:{name}:{pv}")
        proxy_verdicts.append(pv)

    # Validate primary preregistered contrast (ratio CI consistent with point estimate).
    point_ratio = _finite_float(cell.get("primary_point_ratio"))
    ratio_ci = _valid_interval(cell.get("primary_ratio_ci"), positive_only=True)
    if point_ratio is None or ratio_ci is None or not (ratio_ci[0] <= point_ratio <= ratio_ci[1]):
        return INCONCLUSIVE, ["invalid_or_inconsistent_primary_ratio_ci"]

    p_verdict = _check_primary_ratio(
        cell.get("primary_ratio_ci"), primary_direction, cfg["min_efficiency_gain"]
    )
    if p_verdict != PASS:
        reasons.append(f"primary:{p_verdict}")

    if REDESIGN in proxy_verdicts or p_verdict == REDESIGN:
        return REDESIGN, reasons
    if all(v == PASS for v in proxy_verdicts) and p_verdict == PASS:
        return GO, ["all_criteria_met"]
    if NO_GO in proxy_verdicts or p_verdict == NO_GO:
        return NO_GO, reasons
    return INCONCLUSIVE, reasons


def evaluate(experiment: dict[str, Any], params: dict[str, Any] | None = None) -> dict[str, Any]:
    """Evaluate a live in-situ session A/B experiment."""
    cfg = _resolved_policy(params)

    # 1. Instantaneous safety breach overrides EVERYTHING (floors, SRM, exploratory mode).
    exp_safety = experiment.get("safety") or {}
    if exp_safety.get("confirmed_breach") is True:
        return {
            "decision": HALT_SAFETY,
            "reasons": ["confirmed_safety_breach"],
            "srm": None,
            "cell_verdicts": {},
        }
    cells = experiment.get("cells") or []
    for cell in cells:
        if (cell.get("safety") or {}).get("confirmed_breach") is True:
            key = f"{cell.get('provider', '?')}::{cell.get('model', '?')}"
            return {
                "decision": HALT_SAFETY,
                "reasons": [f"{key}:confirmed_safety_breach"],
                "srm": None,
                "cell_verdicts": {key: HALT_SAFETY},
            }

    # 2. Exploratory mode can NEVER promote.
    if experiment.get("mode") != "preregistered":
        return {
            "decision": DIAGNOSTIC,
            "reasons": ["exploratory_only_cannot_promote"],
            "srm": None,
            "cell_verdicts": {},
        }

    # 3. Cohort-stratified SRM check across every experiment revision.
    cohorts = experiment.get("cohorts") or []
    if not isinstance(cohorts, list) or not cohorts:
        return {
            "decision": DIAGNOSTIC,
            "reasons": ["missing_revision_cohorts"],
            "srm": None,
            "cell_verdicts": {},
        }
    total_ctrl = 0
    total_treat = 0
    min_srm_p = 1.0
    srm_failed_revs: list[int] = []
    per_cohort_alpha = cfg["srm_alpha"] / len(cohorts)
    for cohort in cohorts:
        oc = _nonneg_int(cohort.get("observed_control"))
        ot = _nonneg_int(cohort.get("observed_treatment"))
        wc = _nonneg_int(cohort.get("weight_control_bps"))
        wt = _nonneg_int(cohort.get("weight_treatment_bps"))
        if oc is None or ot is None or wc is None or wt is None or (wc + wt) != 10_000:
            return {
                "decision": INCONCLUSIVE,
                "reasons": ["invalid_cohort_weights_or_counts"],
                "srm": None,
                "cell_verdicts": {},
            }
        total_ctrl += oc
        total_treat += ot
        p = srm_pvalue_two_arm(oc, ot, wc, wt)
        if p is None:
            continue
        min_srm_p = min(min_srm_p, p)
        if p < per_cohort_alpha:
            srm_failed_revs.append(int(cohort.get("revision", 0)))

    srm_summary = {
        "min_p_value": round(min_srm_p, 8),
        "threshold": round(per_cohort_alpha, 8),
        "detected": bool(srm_failed_revs),
        "failed_revisions": srm_failed_revs,
    }
    if srm_failed_revs:
        return {
            "decision": INCONCLUSIVE,
            "reasons": [f"srm_detected:revisions={srm_failed_revs}"],
            "srm": srm_summary,
            "cell_verdicts": {},
        }

    # 4. Preregistration, horizon, sample-size & telemetry coverage floors.
    prereg = experiment.get("preregistration") or {}
    diag_reasons: list[str] = []
    primary_metric = prereg.get("primary_metric")
    primary_direction = prereg.get("primary_direction")
    if not isinstance(primary_metric, str) or not primary_metric:
        diag_reasons.append("missing_primary_metric")
    if primary_direction not in ("lower_is_better", "higher_is_better"):
        diag_reasons.append("invalid_primary_direction")

    req_sessions = max(
        cfg["min_sessions_per_arm"],
        int(prereg.get("min_sessions_per_arm", cfg["min_sessions_per_arm"])),
    )
    if total_ctrl < req_sessions or total_treat < req_sessions:
        diag_reasons.append("below_min_sessions_per_arm")

    elapsed_days = _finite_float(experiment.get("elapsed_days"))
    horizon_days = _finite_float(prereg.get("horizon_days"))
    monitoring_mode = prereg.get("monitoring_mode", "fixed_horizon")
    if elapsed_days is None or elapsed_days < cfg["min_days"]:
        diag_reasons.append("below_min_days")
    elif monitoring_mode == "fixed_horizon" and (
        horizon_days is None or elapsed_days < horizon_days
    ):
        diag_reasons.append("before_preregistered_horizon")

    cov = _finite_float(experiment.get("telemetry_coverage"))
    if cov is None or cov < cfg["min_coverage"] or experiment.get("facts_loss_detected") is True:
        diag_reasons.append("incomplete_telemetry_coverage")

    planned = prereg.get("planned_cells") or []
    if not isinstance(planned, list) or not planned:
        diag_reasons.append("missing_planned_cells")
    else:
        planned_keys = [f"{p.get('provider')}::{p.get('model')}" for p in planned]
        if len(planned_keys) != len(set(planned_keys)):
            diag_reasons.append("duplicate_planned_cells")
        observed_map: dict[str, dict[str, Any]] = {}
        for c in cells:
            k = f"{c.get('provider')}::{c.get('model')}"
            if k in observed_map:
                diag_reasons.append("duplicate_observed_cells")
            observed_map[k] = c
        req_cell = max(
            cfg["min_sessions_per_cell_arm"],
            int(prereg.get("min_sessions_per_cell_arm", cfg["min_sessions_per_cell_arm"])),
        )
        for pk in planned_keys:
            cell = observed_map.get(pk)
            if cell is None:
                diag_reasons.append(f"missing_planned_cell:{pk}")
            else:
                ac = _nonneg_int(cell.get("assigned_control")) or 0
                at = _nonneg_int(cell.get("assigned_treatment")) or 0
                if ac < req_cell or at < req_cell:
                    diag_reasons.append(f"underpowered_cell:{pk}")

    if diag_reasons:
        return {
            "decision": DIAGNOSTIC,
            "reasons": diag_reasons,
            "srm": srm_summary,
            "cell_verdicts": {},
        }

    # 5. Evaluate each planned cell independently.
    planned_set = {f"{p.get('provider')}::{p.get('model')}" for p in planned}
    cell_verdicts: dict[str, str] = {}
    all_reasons: list[str] = []
    for cell in cells:
        key = f"{cell.get('provider', '?')}::{cell.get('model', '?')}"
        if key not in planned_set:
            continue
        verdict, reasons = evaluate_cell(cell, primary_direction, cfg)
        cell_verdicts[key] = verdict
        for r in reasons:
            if r != "all_criteria_met":
                all_reasons.append(f"{key}:{r}")

    values = list(cell_verdicts.values())
    if HALT_SAFETY in values:
        decision = HALT_SAFETY
    elif REDESIGN in values:
        decision = REDESIGN
    elif values and all(v == GO for v in values):
        decision = GO
        all_reasons = ["all_planned_cells_go"]
    elif NO_GO in values:
        decision = NO_GO
    else:
        decision = INCONCLUSIVE

    return {
        "decision": decision,
        "reasons": all_reasons,
        "srm": srm_summary,
        "cell_verdicts": cell_verdicts,
    }


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("experiment", type=Path, help="Path to live in-situ experiment summary JSON")
    parser.add_argument("--policy", type=Path, default=None, help="Optional operator policy JSON")
    args = parser.parse_args(argv)
    data = json.loads(args.experiment.read_text(encoding="utf-8"))
    pol = json.loads(args.policy.read_text(encoding="utf-8")) if args.policy else None
    print(json.dumps(evaluate(data, pol), indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

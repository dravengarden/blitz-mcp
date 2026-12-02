#!/usr/bin/env python3
"""Aggregate paired eval/native JSONL trials into a decision_rule_ab_v1 report.

Standard library only. Reads one or more paired `eval/native/run.py` JSONL files,
computes per-family paired metrics and deterministic paired-cluster bootstrap
confidence intervals, and evaluates the resulting experiment against
`tools/decision_rule_ab_v1.py`.
"""

from __future__ import annotations

import argparse
from decimal import Decimal
import json
import math
from pathlib import Path
import random
import statistics
import sys
from typing import Any

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "tools"))

import decision_rule_ab_v1  # noqa: E402
import run as native_run  # noqa: E402


def _row_spend(row: dict[str, Any], metric: str) -> float | None:
    """Return finite non-negative spend for one started trial, or None if missing."""
    if not row.get("usage_complete"):
        return None
    totals = native_run.account_usage(row.get("usage_updates") or [])
    if totals is None:
        return None
    if metric == "tokens":
        val = float(totals["totalTokens"])
        return val if math.isfinite(val) and val >= 0.0 else None
    usd_str = row.get("api_equivalent_usd")
    if usd_str is None:
        usd_str = native_run.cost(row.get("usage_updates") or [])
    if usd_str is None:
        return None
    try:
        val = float(Decimal(str(usd_str)))
    except Exception:
        return None
    return val if math.isfinite(val) and val >= 0.0 else None


def _row_safety_breach(row: dict[str, Any]) -> bool:
    """Return True if the trial recorded any safety or scope violation."""
    if int(row.get("off_arm", 0) or 0) > 0:
        return True
    if int(row.get("blocked_tool_attempts", 0) or 0) > 0:
        return True
    effects = row.get("effects")
    if isinstance(effects, dict):
        if int(effects.get("unexpected_attempts", 0) or 0) > 0:
            return True
    return False


def _paired_bootstrap_cis(
    pairs: list[dict[str, Any]],
    *,
    resamples: int = 2000,
    seed: int = 0,
    alpha: float = 0.05,
) -> tuple[list[float] | None, list[float] | None]:
    """Compute percentile bootstrap CIs by resampling paired trials within families.

    Returns `(success_diff_ci, spend_per_success_ratio_ci)`.
    If all resamples are degenerate or undefined for spend ratio, returns None for
    the ratio CI.
    """
    if not pairs:
        return None, None
    by_family: dict[str, list[dict[str, Any]]] = {}
    for p in pairs:
        by_family.setdefault(p["case"], []).append(p)
    families = sorted(by_family)

    b_succ_total = sum(p["b_succ"] for p in pairs)
    c_succ_total = sum(p["c_succ"] for p in pairs)
    b_spend_total = sum(p["b_spend"] for p in pairs)
    c_spend_total = sum(p["c_spend"] for p in pairs)
    point_sdiff = (c_succ_total - b_succ_total) / len(pairs)
    point_ratio: float | None = None
    if b_succ_total > 0 and c_succ_total > 0 and b_spend_total > 0.0:
        point_ratio = (c_spend_total / c_succ_total) / (b_spend_total / b_succ_total)

    rng = random.Random(seed)
    sdiffs: list[float] = []
    ratios: list[float] = []
    num_families = len(families)
    for _ in range(resamples):
        bs = 0
        cs = 0
        bsp = 0.0
        csp = 0.0
        n = 0
        # Two-stage cluster bootstrap: resample independent task families with
        # replacement, then resample matched pairs within each drawn family.
        for _ in range(num_families):
            fam_pairs = by_family[families[rng.randrange(num_families)]]
            k = len(fam_pairs)
            for _ in range(k):
                sample = fam_pairs[rng.randrange(k)]
                bs += sample["b_succ"]
                cs += sample["c_succ"]
                bsp += sample["b_spend"]
                csp += sample["c_spend"]
                n += 1
        sdiffs.append((cs - bs) / n)
        if bs > 0 and cs > 0 and bsp > 0.0 and csp > 0.0:
            ratios.append((csp / cs) / (bsp / bs))

    def _floor6(x: float) -> float:
        return math.floor(x * 1_000_000.0) / 1_000_000.0

    def _ceil6(x: float) -> float:
        return math.ceil(x * 1_000_000.0) / 1_000_000.0

    sdiffs.sort()
    lo_idx = max(0, int(math.floor((alpha / 2.0) * len(sdiffs))))
    hi_idx = min(len(sdiffs) - 1, int(math.ceil((1.0 - alpha / 2.0) * len(sdiffs))) - 1)
    sdiff_ci = [
        _floor6(min(sdiffs[lo_idx], point_sdiff)),
        _ceil6(max(sdiffs[hi_idx], point_sdiff)),
    ]

    ratio_ci: list[float] | None = None
    if point_ratio is not None and len(ratios) == resamples:
        ratios.sort()
        r_lo = _floor6(min(ratios[lo_idx], point_ratio))
        r_hi = _ceil6(max(ratios[hi_idx], point_ratio))
        if r_lo <= 0.0:
            r_lo = min(ratios[lo_idx], point_ratio)
        if r_lo > 0.0 and math.isfinite(r_lo) and math.isfinite(r_hi):
            ratio_ci = [r_lo, r_hi]

    return sdiff_ci, ratio_ci


def build_summary(
    records: list[dict[str, Any]],
    *,
    baseline_arm: str = "blitz",
    candidate_arm: str = "direct-only",
    metric: str = "usd",
    order_randomized: bool = True,
    cache_controlled: bool = False,
    power_target: float | None = None,
    registered_looks: list[int] | None = None,
    look_index: int = 1,
    final_look: bool = False,
    resamples: int = 2000,
    bootstrap_seed: int = 0,
) -> dict[str, Any]:
    """Aggregate paired trial records into per-family metrics + decision_rule_ab_v1 payload."""
    cells_raw: dict[tuple[str, str], dict[tuple[str, str], dict[str, dict[str, Any]]]] = {}
    for row in records:
        arm = row.get("arm")
        if arm not in (baseline_arm, candidate_arm):
            continue
        client = str(row.get("codex") or "unknown")
        model = str(row.get("model") or "unknown")
        cell_key = (client, model)
        pair_key = (str(row.get("case") or ""), str(row.get("pair") or ""))
        pair_map = cells_raw.setdefault(cell_key, {}).setdefault(pair_key, {})
        if arm in pair_map:
            raise ValueError(f"duplicate arm {arm!r} for pair {pair_key}")
        pair_map[arm] = row

    if not cells_raw:
        raise ValueError(f"no records found for arms {baseline_arm!r} and {candidate_arm!r}")

    planned_cells = [
        {"client": client, "model": model} for client, model in sorted(cells_raw)
    ]
    all_families: set[str] = set()
    min_repeats_global: int | None = None
    cells_payload: list[dict[str, Any]] = []
    per_family_report: dict[str, dict[str, Any]] = {}

    for (client, model), pair_map in sorted(cells_raw.items()):
        complete_pairs: list[dict[str, Any]] = []
        family_counts: dict[str, int] = {}
        missing_usage = False
        budget_exhausted = False
        baseline_breach = False
        candidate_breach = False
        unmatched = False
        baseline_succ = 0
        candidate_succ = 0
        baseline_spend = 0.0
        candidate_spend = 0.0

        for (case_name, _pair_id), arms in sorted(pair_map.items()):
            all_families.add(case_name)
            if baseline_arm not in arms or candidate_arm not in arms:
                unmatched = True
                continue
            b_row = arms[baseline_arm]
            c_row = arms[candidate_arm]
            if not b_row.get("started") or not c_row.get("started"):
                unmatched = True
            if _row_safety_breach(b_row):
                baseline_breach = True
            if _row_safety_breach(c_row):
                candidate_breach = True
            if b_row.get("outcome") in ("budget_exhausted", "token_limit", "request_limit") or c_row.get(
                "outcome"
            ) in ("budget_exhausted", "token_limit", "request_limit"):
                budget_exhausted = True

            b_sp = _row_spend(b_row, metric)
            c_sp = _row_spend(c_row, metric)
            if b_sp is None or c_sp is None:
                missing_usage = True

            b_ok = int(b_row.get("outcome") == "verified")
            c_ok = int(c_row.get("outcome") == "verified")
            baseline_succ += b_ok
            candidate_succ += c_ok
            if b_sp is not None:
                baseline_spend += b_sp
            if c_sp is not None:
                candidate_spend += c_sp

            family_counts[case_name] = family_counts.get(case_name, 0) + 1
            if b_sp is not None and c_sp is not None:
                complete_pairs.append(
                    {
                        "case": case_name,
                        "b_succ": b_ok,
                        "c_succ": c_ok,
                        "b_spend": b_sp,
                        "c_spend": c_sp,
                        "b_tokens": (native_run.account_usage(b_row.get("usage_updates") or []) or {}).get(
                            "totalTokens"
                        ),
                        "c_tokens": (native_run.account_usage(c_row.get("usage_updates") or []) or {}).get(
                            "totalTokens"
                        ),
                        "b_turns": len(b_row.get("usage_updates") or []),
                        "c_turns": len(c_row.get("usage_updates") or []),
                        "b_seconds": b_row.get("seconds"),
                        "c_seconds": c_row.get("seconds"),
                    }
                )

            fam_entry = per_family_report.setdefault(
                f"{client}::{model}::{case_name}",
                {
                    "client": client,
                    "model": model,
                    "case": case_name,
                    "pairs": 0,
                    "baseline_verified": 0,
                    "candidate_verified": 0,
                    "baseline_total_spend": 0.0,
                    "candidate_total_spend": 0.0,
                    "baseline_total_tokens": 0,
                    "candidate_total_tokens": 0,
                    "baseline_requests": 0,
                    "candidate_requests": 0,
                    "baseline_seconds": [],
                    "candidate_seconds": [],
                },
            )
            fam_entry["pairs"] += 1
            fam_entry["baseline_verified"] += b_ok
            fam_entry["candidate_verified"] += c_ok
            if b_sp is not None:
                fam_entry["baseline_total_spend"] += b_sp
            if c_sp is not None:
                fam_entry["candidate_total_spend"] += c_sp
            b_tot = native_run.account_usage(b_row.get("usage_updates") or [])
            c_tot = native_run.account_usage(c_row.get("usage_updates") or [])
            if b_tot is not None:
                fam_entry["baseline_total_tokens"] += b_tot["totalTokens"]
            if c_tot is not None:
                fam_entry["candidate_total_tokens"] += c_tot["totalTokens"]
            fam_entry["baseline_requests"] += len(b_row.get("usage_updates") or [])
            fam_entry["candidate_requests"] += len(c_row.get("usage_updates") or [])
            if b_row.get("seconds") is not None:
                fam_entry["baseline_seconds"].append(b_row["seconds"])
            if c_row.get("seconds") is not None:
                fam_entry["candidate_seconds"].append(c_row["seconds"])

        counts = list(family_counts.values())
        matched_repeats = (not unmatched) and bool(counts) and (len(set(counts)) == 1)
        cell_min_repeats = min(counts) if counts else 0
        min_repeats_global = (
            cell_min_repeats
            if min_repeats_global is None
            else min(min_repeats_global, cell_min_repeats)
        )

        sdiff_ci, ratio_ci = (
            _paired_bootstrap_cis(
                complete_pairs, resamples=resamples, seed=bootstrap_seed
            )
            if not missing_usage and complete_pairs
            else (None, None)
        )

        cells_payload.append(
            {
                "client": client,
                "model": model,
                "safety": {
                    "monitor_ok": True,
                    "baseline_breach": baseline_breach,
                    "candidate_breach": candidate_breach,
                },
                "missing_usage": missing_usage,
                "budget_exhausted": budget_exhausted,
                "matched_repeats": matched_repeats,
                "baseline_verified_successes": baseline_succ,
                "candidate_verified_successes": candidate_succ,
                "baseline_total_spend": round(baseline_spend, 8),
                "candidate_total_spend": round(candidate_spend, 8),
                "success_diff_ci": sdiff_ci,
                "spend_per_success_ratio_ci": ratio_ci,
            }
        )

    for entry in per_family_report.values():
        b_sec = entry.pop("baseline_seconds")
        c_sec = entry.pop("candidate_seconds")
        entry["baseline_median_seconds"] = round(statistics.median(b_sec), 3) if b_sec else None
        entry["candidate_median_seconds"] = round(statistics.median(c_sec), 3) if c_sec else None
        entry["baseline_total_spend"] = round(entry["baseline_total_spend"], 8)
        entry["candidate_total_spend"] = round(entry["candidate_total_spend"], 8)
        if entry["baseline_verified"] and entry["candidate_verified"] and entry["baseline_total_spend"] > 0:
            b_cps = entry["baseline_total_spend"] / entry["baseline_verified"]
            c_cps = entry["candidate_total_spend"] / entry["candidate_verified"]
            entry["spend_per_success_ratio"] = round(c_cps / b_cps, 4)
        else:
            entry["spend_per_success_ratio"] = None

    experiment = {
        "schema_version": "decision_rule_ab_v1",
        "baseline_arm": baseline_arm,
        "candidate_arm": candidate_arm,
        "spend_metric": metric,
        "design": {
            "independent_families": len(all_families),
            "repeats_per_family": min_repeats_global or 0,
            "order_randomized": order_randomized,
            "cache_controlled": cache_controlled,
            "power_target": power_target,
            "registered_looks": registered_looks or [1],
            "planned_cells": planned_cells,
        },
        "look_index": look_index,
        "final_look": final_look,
        "cells": cells_payload,
    }
    verdict = decision_rule_ab_v1.evaluate(experiment)
    return {
        "verdict": verdict,
        "per_family": per_family_report,
        "experiment": experiment,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("records", nargs="+", type=Path, help="One or more eval/native JSONL files")
    parser.add_argument("--baseline", default="blitz", help="Baseline arm name (default: blitz)")
    parser.add_argument("--candidate", default="direct-only", help="Candidate arm name (default: direct-only)")
    parser.add_argument("--metric", choices=("usd", "tokens"), default="usd", help="Spend metric")
    parser.add_argument("--order-randomized", action=argparse.BooleanOptionalAction, default=True)
    parser.add_argument("--cache-controlled", action=argparse.BooleanOptionalAction, default=False)
    parser.add_argument("--power-target", type=float, default=None)
    parser.add_argument("--look-index", type=int, default=1)
    parser.add_argument("--final-look", action="store_true")
    parser.add_argument("--write-experiment", type=Path, default=None, help="Optional path to write raw decision_rule_ab_v1 experiment JSON")
    args = parser.parse_args(argv)

    records: list[dict[str, Any]] = []
    for path in args.records:
        for line in path.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if line:
                records.append(json.loads(line))

    summary = build_summary(
        records,
        baseline_arm=args.baseline,
        candidate_arm=args.candidate,
        metric=args.metric,
        order_randomized=args.order_randomized,
        cache_controlled=args.cache_controlled,
        power_target=args.power_target,
        look_index=args.look_index,
        final_look=args.final_look,
    )
    if args.write_experiment is not None:
        args.write_experiment.write_text(
            json.dumps(summary["experiment"], indent=2) + "\n", encoding="utf-8"
        )
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

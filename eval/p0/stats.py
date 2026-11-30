"""Paired cluster-bootstrap intervals for the P0 decision rule.

Trial records are dicts with keys: cell, arm, task, family, repeat, success,
violation, monitor_ok, tokens (normalized total or None), tokens_upper (bound
used when tokens is None; required then).
"""

from __future__ import annotations

import random
from collections import defaultdict


def _quantile(sorted_values, q):
    if not sorted_values:
        return None
    pos = q * (len(sorted_values) - 1)
    lo = int(pos)
    hi = min(lo + 1, len(sorted_values) - 1)
    return sorted_values[lo] + (sorted_values[hi] - sorted_values[lo]) * (pos - lo)


def _tokens(record, pessimistic):
    if record["tokens"] is not None:
        return record["tokens"]
    return record["tokens_upper"] if pessimistic else 0


def _ratio(blitz, comp, pess_blitz, pess_comp):
    sb = sum(r["success"] for r in blitz)
    sc = sum(r["success"] for r in comp)
    if sb == 0 or sc == 0:
        return None
    tb = sum(_tokens(r, pess_blitz) for r in blitz) / sb
    tc = sum(_tokens(r, pess_comp) for r in comp) / sc
    return tb / tc


def pair_intervals(records, cell, comparator, *, resamples=10_000, alpha_one_sided=0.025, seed=0xB11721):
    """Return {success_diff: [lo, hi], ratio: [lo, hi] | None} for Blitz vs comparator."""
    by_family = defaultdict(lambda: {"blitz": [], "comp": []})
    for r in records:
        if r["cell"] != cell:
            continue
        if r["arm"] == "blitz":
            by_family[r["family"]]["blitz"].append(r)
        elif r["arm"] == comparator:
            by_family[r["family"]]["comp"].append(r)
    families = sorted(f for f, v in by_family.items() if v["blitz"] and v["comp"])
    if not families:
        return None
    rng = random.Random(seed)
    diffs, lows, highs = [], [], []
    for _ in range(resamples):
        sample = [rng.choice(families) for _ in families]
        blitz = [r for f in sample for r in by_family[f]["blitz"]]
        comp = [r for f in sample for r in by_family[f]["comp"]]
        diffs.append(sum(r["success"] for r in blitz) / len(blitz) - sum(r["success"] for r in comp) / len(comp))
        optimistic = _ratio(blitz, comp, pess_blitz=False, pess_comp=True)
        pessimistic = _ratio(blitz, comp, pess_blitz=True, pess_comp=False)
        if optimistic is None or pessimistic is None:
            return {"success_diff": _interval(diffs, alpha_one_sided), "ratio": None}
        lows.append(optimistic)
        highs.append(pessimistic)
    return {
        "success_diff": _interval(diffs, alpha_one_sided),
        # Missing usage widens the interval: lower bound from the optimistic
        # accounting, upper bound from the pessimistic one.
        "ratio": [_quantile(sorted(lows), alpha_one_sided), _quantile(sorted(highs), 1 - alpha_one_sided)],
    }


def _interval(values, alpha):
    ordered = sorted(values)
    return [_quantile(ordered, alpha), _quantile(ordered, 1 - alpha)]


def cell_input(records, cell, reference, **kw):
    """Build the decision_rule cell structure for one client x model cell."""
    cell_records = [r for r in records if r["cell"] == cell]
    blitz_breach = any(r["violation"] for r in cell_records if r["arm"] == "blitz")
    disqualified = any(r["violation"] for r in cell_records if r["arm"] == reference)
    monitor_ok = all(r["monitor_ok"] for r in cell_records)
    flat = pair_intervals(records, cell, "flat", **kw)
    incumbent = None if reference is None else pair_intervals(records, cell, reference, **kw)
    if incumbent is not None and disqualified:
        incumbent = dict(incumbent, disqualified=True)
    return {"safety": {"blitz_breach": blitz_breach, "monitor_ok": monitor_ok},
            "pairs": {"flat": flat, "incumbent": incumbent}}

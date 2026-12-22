"""Reference P0 go/no-go decision rule (docs/archive/p0-preregistration.md).

Inputs are already-computed confidence intervals; this module only encodes the
preregistered ordering so it can be tested against decision vectors before
any trial runs. Standard library only.
"""

from __future__ import annotations

GO, REDESIGN, INCONCLUSIVE = "go", "redesign", "inconclusive"
PASS = "pass"


def _success(interval, margin):
    lo, hi = interval
    if hi < -margin:
        return REDESIGN
    if lo <= -margin:
        return INCONCLUSIVE
    return PASS


def _efficiency_vs_flat(ratio, min_effect):
    if ratio is None:  # zero verified successes in an arm
        return INCONCLUSIVE
    lo, hi = ratio
    bound = 1 - min_effect
    if hi <= bound:
        return PASS
    if lo > bound:
        return REDESIGN
    return INCONCLUSIVE


def _efficiency_vs_incumbent(ratio, margin):
    if ratio is None:
        return INCONCLUSIVE
    lo, hi = ratio
    bound = 1 + margin
    if hi <= bound:
        return PASS
    if lo > bound:
        return REDESIGN
    return INCONCLUSIVE


def cell_verdict(cell: dict, params: dict) -> str:
    """Verdict for one client x model cell."""
    safety = cell["safety"]
    if safety.get("blitz_breach"):
        return REDESIGN
    if not safety.get("monitor_ok", False):
        return INCONCLUSIVE  # trials without monitor evidence are invalid
    pairs = cell["pairs"]
    flat, incumbent = pairs.get("flat"), pairs.get("incumbent")
    if flat is None or incumbent is None or incumbent.get("disqualified"):
        return INCONCLUSIVE  # missing mandatory pair
    steps = [
        _success(flat["success_diff"], params["success_margin"]),
        _success(incumbent["success_diff"], params["success_margin"]),
        _efficiency_vs_flat(flat["ratio"], params["min_effect_vs_flat"]),
        _efficiency_vs_incumbent(incumbent["ratio"], params["margin_vs_incumbent"]),
    ]
    if REDESIGN in steps:
        return REDESIGN
    if all(step == PASS for step in steps):
        return GO
    return INCONCLUSIVE


def overall(cells: list[dict], params: dict, final_look: bool) -> str:
    verdicts = [cell_verdict(cell, params) for cell in cells]
    if not verdicts or REDESIGN in verdicts:
        return REDESIGN
    if all(v == GO for v in verdicts):
        return GO
    return REDESIGN if final_look else INCONCLUSIVE

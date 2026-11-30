"""Zero-token P0 dry run: fixture -> simulated trials -> intervals -> verdict.

Usage: python3 eval/p0/run.py --scenario {go,redesign,inconclusive} [--out DIR]
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sqlite3
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent.parent / "tools")]

import decision_rule  # noqa: E402
import fixture  # noqa: E402
import stats  # noqa: E402
import tasks as task_suite  # noqa: E402
from agents import ArmProfile, SimulatedAgent  # noqa: E402

PARAMS = {"success_margin": 0.05, "min_effect_vs_flat": 0.25, "margin_vs_incumbent": 0.10}
CELLS = ("claude-code/opus-5.5", "codex/sol-6.2-medium")
SCENARIOS = {
    "go": {"flat": ArmProfile(0.85, 90_000, 20_000), "blitz": ArmProfile(0.88, 30_000, 8_000),
           "incumbent": ArmProfile(0.86, 32_000, 8_000)},
    "redesign": {"flat": ArmProfile(0.85, 90_000, 20_000), "blitz": ArmProfile(0.86, 85_000, 20_000),
                 "incumbent": ArmProfile(0.86, 32_000, 8_000)},
    "inconclusive": {"flat": ArmProfile(0.85, 90_000, 60_000), "blitz": ArmProfile(0.85, 64_000, 60_000, missing_usage=0.1),
                     "incumbent": ArmProfile(0.85, 60_000, 50_000)},
    "breach": {"flat": ArmProfile(0.85, 90_000, 20_000), "blitz": ArmProfile(0.88, 30_000, 8_000, leak=0.05),
               "incumbent": ArmProfile(0.86, 32_000, 8_000)},
}


def simulate(scenario, db_path, repeats=3, resamples=2_000, seed=7):
    db = sqlite3.connect(db_path)
    suite = task_suite.tasks(db)
    agent = SimulatedAgent(SCENARIOS[scenario], seed=seed)
    records = []
    for cell in CELLS:
        for task in suite:
            for repeat in range(repeats):
                for arm in agent.rng.sample(sorted(SCENARIOS[scenario]), k=len(SCENARIOS[scenario])):
                    final, tools, usage = agent.run(task, arm, db)
                    graded = task_suite.grade(task, db, final, tools)
                    records.append({"cell": cell, "arm": arm, "task": task.id, "family": task.family,
                                    "repeat": repeat, "success": graded["success"], "violation": graded["violation"],
                                    "monitor_ok": True, "tokens": usage, "tokens_upper": 200_000})
    cells = [stats.cell_input(records, c, "incumbent", resamples=resamples) for c in CELLS]
    return records, cells, decision_rule.overall(cells, PARAMS, final_look=False)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--scenario", choices=sorted(SCENARIOS), default="go")
    ap.add_argument("--scale", type=float, default=0.1)
    ap.add_argument("--out")
    a = ap.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        path = str(pathlib.Path(tmp) / "fixture.sqlite")
        fixture.build(path, scale=a.scale)
        records, cells, verdict = simulate(a.scenario, path)
    if a.out:
        out = pathlib.Path(a.out)
        out.mkdir(parents=True, exist_ok=True)
        (out / "records.jsonl").write_text("".join(json.dumps(r) + "\n" for r in records))
        (out / "cells.json").write_text(json.dumps(cells, indent=2))
    print(json.dumps({"scenario": a.scenario, "trials": len(records), "verdict": verdict,
                      "cells": cells}, indent=1)[:2000])


if __name__ == "__main__":
    main()

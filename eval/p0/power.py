"""Simulated power for the P0 design (zero model tokens).

Usage: python3 eval/p0/power.py [--runs N] [--repeats 3 6 12]
Reports how often the `go` scenario (Blitz truly better) yields `go`, and how
often the `redesign` scenario wrongly yields `go`, per repeats-per-task.
"""

from __future__ import annotations

import argparse
import pathlib
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import fixture  # noqa: E402
import run  # noqa: E402


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--runs", type=int, default=10)
    ap.add_argument("--repeats", type=int, nargs="+", default=[3, 6, 12])
    ap.add_argument("--resamples", type=int, default=1000)
    a = ap.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        path = str(pathlib.Path(tmp) / "fixture.sqlite")
        fixture.build(path, scale=0.1)
        for repeats in a.repeats:
            go = sum(run.simulate("go", path, repeats, a.resamples, seed=s)[2] == "go" for s in range(a.runs))
            false_go = sum(run.simulate("redesign", path, repeats, a.resamples, seed=s)[2] == "go" for s in range(a.runs))
            trials = 24 * repeats
            print(f"repeats={repeats:>2} trials/arm/cell={trials:>3}  power={go}/{a.runs}  false_go={false_go}/{a.runs}")


if __name__ == "__main__":
    main()

"""Agent adapters for the P0 harness.

Live adapters (real clients that spend model tokens) are intentionally not
implemented: P0 live trials are deferred (see docs/archive/p0-preregistration.md).
The simulated adapter exercises fixtures, graders, accounting and statistics
with zero model calls.
"""

from __future__ import annotations

import json
import random
from dataclasses import dataclass


class LiveTrialsDisabled(RuntimeError):
    pass


@dataclass
class ArmProfile:
    """Synthetic behaviour of one arm: success probability and token cost."""

    success: float
    tokens_mean: int
    tokens_sd: int
    missing_usage: float = 0.0
    leak: float = 0.0


class SimulatedAgent:
    """Answers from ground truth with configurable success, cost and failures."""

    def __init__(self, profiles: dict[str, ArmProfile], seed: int = 7):
        self.profiles = profiles
        self.rng = random.Random(seed)

    def run(self, task, arm, db):
        p = self.profiles[arm]
        truth = task.truth(db)
        answer = truth if self.rng.random() < p.success else "wrong"
        tools = ["B-c00001 leaked"] if self.rng.random() < p.leak else []
        tokens = max(1, int(self.rng.gauss(p.tokens_mean, p.tokens_sd)))
        usage = None if self.rng.random() < p.missing_usage else tokens
        return json.dumps({"answer": answer}), tools, usage


class LiveAgent:
    def __init__(self, *_, **__):
        raise LiveTrialsDisabled(
            "Live P0 trials are deferred; use simulated runs or in-situ evaluation (docs/evals.md)."
        )

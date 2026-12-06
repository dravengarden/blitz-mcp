# Historical P0 statistical simulation and preregistration

The v0.1 P0 proposal was a proposed, not frozen, three-arm comparison
of flat tools, a lean CodeAct surface and a reference incumbent. Live
trials were deferred. The proposed design and zero-token power
simulation are preserved in the original
[preregistration](https://github.com/dravengarden/blitz-mcp/blob/release/v0.1/docs/spike/p0-preregistration.md)
on `release/v0.1` (tag
[v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).
Neither the simulated outcomes nor the old surface/runtime describe
v2 performance.

The current repository retains the standalone
[P0 simulation](../../eval/p0/README.md) and its historical
[decision policy](../../tools/decision_rule.py) for testing statistical
accounting, grading and interval decisions. Its inputs are authored,
and its live adapters refuse to run. For example, from the root:

```sh
nix develop --no-update-lock-file -c python3 eval/p0/run.py --scenario go
nix develop --no-update-lock-file -c python3 eval/p0/power.py --runs 8 --repeats 3 12 20
nix develop --no-update-lock-file -c python3 -m unittest discover -s eval/p0
```

Modern v2 verification instead uses the
[deterministic benchmarks](../../benchmarks/README.md),
[conformance](../../conformance/README.md), interop and synthetic
replay. For a future independent empirical comparison, consult
[evals](../evals.md) and the separate paired/in-situ decision rules.
No paid live-model run is part of this build.

# Historical P0 statistical simulation

This standalone fixture/Monte Carlo exercise is retained to check accounting,
grading, and confidence-interval decisions. It does not depend on the former
v0.1 MCP server or spec, and is not a measurement of the v2 libraries. All
trial outcomes and token numbers are simulated. Live adapters refuse to start.

| File | Purpose |
| --- | --- |
| `fixture.py` | Deterministic synthetic two-tenant SQLite fixture |
| `tasks.py` | Synthetic tasks with SQL ground truth and graders |
| `agents.py` | Synthetic outcomes and usage; no model calls |
| `stats.py` | Paired cluster bootstrap and missing-usage bounds |
| `run.py` | Dry run through the historical three-arm decision rule |
| `power.py` | Simulated power |
| `test_p0.py` | Offline regression tests |

```sh
python3 eval/p0/run.py --scenario go
python3 eval/p0/power.py --runs 8 --repeats 3 12 20
python3 -m unittest discover -s eval/p0
```

For v2 protocol and presentation comparisons, see
[benchmarks](../../benchmarks/README.md).

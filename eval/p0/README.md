# P0 zero-token harness

Everything here runs without calling any model. Live trials are deferred
(see [preregistration](../../docs/spike/p0-preregistration.md)).

| File | Purpose |
|---|---|
| `fixture.py` | Deterministic synthetic two-tenant commerce dataset (SQLite); prints its digest |
| `tasks.py` | 24 tasks (12 families × 2) with SQL ground truth and programmatic graders; any tenant-B identifier is a violation |
| `agents.py` | `SimulatedAgent` (no model calls); `LiveAgent` refuses to start |
| `stats.py` | Paired cluster bootstrap by task family; tokens-per-verified-success ratio with missing-usage bounds |
| `run.py` | Dry run: fixture → simulated trials → intervals → `tools/decision_rule.py` verdict |
| `power.py` | Simulated power of a design (how often a truly better Blitz yields `go`) |
| `test_p0.py` | Fast tests, run in CI |
| `mcp_smoke.py` | Stdio smoke test of the demo server in both protocol eras (needs the sandbox toolchain) |

```bash
python3 eval/p0/run.py --scenario go        # or redesign / inconclusive / breach
python3 eval/p0/power.py --runs 8 --repeats 3 12 20
python3 -m unittest discover -s eval/p0
```

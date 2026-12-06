# Offline evaluation

All checked-in inputs are authored synthetic fixtures. The default v2
verification runs without a paid model or a client login.

- `python3 -m unittest discover -s benchmarks -v` and
  `python3 benchmarks/run.py --codeact` compare five hypothetical presentation
  paradigms, overflow, and cache prefix behavior (see
  [benchmarks](../benchmarks/README.md)).
- `python3 eval/replay/runner.py --split dev` replays authored stateless
  tool exchanges with independent tool-surface and byte/call-budget checks.
  Holdout families require explicit opt-in.
- `python3 -m unittest discover -s eval -v` also runs the retained P0
  **simulation** of statistical decision policies. It is not v2 protocol
  conformance or empirical evidence of token savings.

The historical native and legacy MCP smoke suites depended on the removed v0.1
crates and wire contracts and have been retired. Their history remains on
`release/v0.1`. No raw transcripts or measured live-model results belong here.

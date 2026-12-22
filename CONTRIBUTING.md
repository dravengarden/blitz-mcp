# Contributing

Use the pinned Nix shell for every command; it holds the exact toolchains.
[AGENTS.md](AGENTS.md) has the engineering rules.

## Checks

CI runs the following, and the strict gates of each SDK
([TypeScript](packages/ts/README.md), [Rust](crates/blitz-mcp/README.md),
[Go](sdk/go/README.md), [Python](packages/python/README.md)):

```sh
nix develop --no-update-lock-file
python3 tools/check_conformance.py --skills-dir skills/
python3 tools/check_knowledge.py
for suite in conformance benchmarks eval; do python3 -m unittest discover -s "$suite"; done
python3 -m unittest discover -s tools -p 'test_*.py'
python3 tools/run_interop_matrix.py > interop.json
python3 tools/publish_evidence.py --check --interop interop.json
bash examples/verify.sh
```

`--preview` adds the MCP 2027-03-30 draft checks to the interop runner.
`tools/run_official_conformance.py` runs the upstream referee.

## Published numbers

The website and README contain sections between `<!-- evidence:... -->` markers.
Do not edit them by hand. Run `tools/publish_evidence.py` without `--check`
after a change to the benchmark, the vectors or the interop coverage.

## Releases

See [packaging and releases](docs/guides/packaging-and-releases.md).

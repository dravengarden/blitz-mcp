# Synthetic stateless replay datasets

Each directory contains one authored `case.json`. Every case declares
`provenance: "synthetic"`, `protocolVersion: "2026-07-28"`, an independent
family and either `split: "dev"` or `"holdout"`. No family may occur in both
splits (even if only one split is being replayed).

A case includes a complete `tools/list` result, finite authored request/reply
pairs, and expected structured results. The independent monitor checks the
actual catalog and tool name against the allowed set, validates stateless RPC
metadata/shape and application schemas, and enforces calls and canonical
response byte budgets. This is fixture replay, not a live server or a model
run; real cross-language calls are in `tools/run_interop_matrix.py`.

```sh
python3 eval/replay/runner.py --split dev
python3 eval/replay/runner.py --split holdout --allow-holdout
python3 tools/scaffold_case.py --id demo-notes --family demo-notes --split dev
```

Review all inputs for synthetic provenance before publishing. Never put actual
logs, hostnames, tenant identifiers, credentials, or private data here.

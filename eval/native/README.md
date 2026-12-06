# Retired native experiments

The native v0.1 runners, protocol-specific fixtures and measured run artifacts
are no longer part of the v2 verification surface. They remain in the historical
`release/v0.1` branch. No live model experiments are run in the v2 repository.

Use [the deterministic v2 benchmarks](../../benchmarks/README.md) and the
[interop runner](../../tools/README.md) instead. The standalone statistical
decision rules in `tools/` still accept independently collected numeric A/B
summaries; they do not spend model tokens.

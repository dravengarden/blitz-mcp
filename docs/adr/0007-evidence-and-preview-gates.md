# ADR 0007: Released default, isolated preview and evidence gates

Status: accepted for v2 ([plan D2, D5 and final gate](../archive/plan-v2-modern-mcp.md)).
Refines [ADR 0003](0003-version-policy.md).

## Context

Protocol proposals and SDK behavior advance at different rates.
Experiments should be possible without altering normal applications.
Deterministic tests can prove contracts and measure modeled bytes;
they cannot establish provider cache hits or agent success.

## Decision

Default to released 2026-07-28 with exact dependency pins. Use the
`next` rollout channel and explicitly opted-in 2027-03-30 preview
APIs. Separate schema directories and language entrypoints prevent
draft leakage into stable code; compiling/importing preview support
does not alone authorize an extension. Negotiate peer support and
label local proposal projections honestly.

Gate this build cycle on model-free shared schemas/vectors, native
toolchains/tests, 4×4 interop with explicit supported coverage, example
smokes, knowledge/Skill validation and the separate official referee
integration. Keep public fixtures synthetic, no real transcripts,
private identifiers, credentials or measured live data. Do not run paid
live-model benchmarks for v2 verification.

Classify design findings as hypothesis or provisional unless actual
powered preregistered paired A/B evidence with monitored safety meets
`decision_rule_ab_v1`. Keep in-situ session analysis separate; do not
equate proxies with verified success.

## Consequences

Stable users do not acquire unrequested draft methods; authors can
explore proposals against explicit contracts and test isolation.
Documentation carries scope, sources, sample and promotion criteria
rather than unsupported universal claims. Final integrated verification
precedes a separate release decision.

See [preview](../../knowledge/frontier-2027-03-30.md),
[evidence policy](../../knowledge/INDEX.md) and
[packaging](../guides/packaging-and-releases.md).

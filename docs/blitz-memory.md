# Blitz Memory (reference server)

A generic, clean-room reference server: scoped memories with evidence, lexical
search, snapshot reads, CodeAct reads, a small set of v1 actions (create/forget
a memory) through a gated `ActionAdapter`, keyed by caller-supplied immutable
scoped IDs and declared idempotent per action (tests include a delayed
`forget` after re-creation and a delayed `create` after `forget`, which must
not resurrect a retired ID), as the example for the "adding actions
safely" guide, local skills, OTel and its own eval suite. It
shares no names, scopes, pipelines, principals or data with any private system.
Rust and TS hosts first; Go and Python hosts follow and must pass the identical
manifest, vectors and eval suite.

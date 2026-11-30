# ADR 0002: One trusted Rust core, thin hosts in four languages

Status: accepted (2026-11-30)

## Context

Rust, Go, TypeScript and Python must be first-class. Re-implementing
authorization, budgets and sandbox supervision four times multiplies the
security surface and the chance of divergent behavior.

## Decision

`blitz-core` (Rust) owns the MCP surface, broker, policy decisions, budgets,
projection, error mapping, sandbox supervision and telemetry. Rust hosts embed
it; other languages run it as a sidecar over an authenticated frame protocol.
Hosts hold backend credentials and are trusted, but they never decide
authorization or budgets; they enforce the core's effective scope only through
gated adapters verified by shared vectors.

## Consequences

One security implementation and one sandbox. Hosts stay small but still carry
a gated enforcement kernel per language. Cross-language equality rests on a
canonical manifest, canonical encoding and shared vectors rather than shared
code.

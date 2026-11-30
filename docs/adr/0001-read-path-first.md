# ADR 0001: Read path first; writes are a separate track

Status: accepted (2026-11-30)

## Context

Three design review rounds of a combined read/write v1 kept finding deeper
exactly-once problems in the write path (crash windows across the core/host
boundary, replica uniqueness, caller-controlled identifiers, external effects),
while the read path converged.

## Decision

v1 ships the lean read profile plus an optional `execute` pass-through that
makes no idempotency claim. Crash-safe writes become **Blitz Writes**: a
standalone specification with a model-checked formal model (TLA+ or P),
reviewed before any implementation, starting with one PostgreSQL transaction
domain and local effects only.

## Consequences

v1 can ship and be measured sooner. Integrators that need writes use the
"adding actions safely" guide and gated action adapters until Blitz Writes
lands. v1 makes no write-recovery comparison claims against incumbents.

---
type: docs_index
description: Design, profile draft, decisions and plans for the Blitz MCP toolkit.
---

# Documentation index

Audience: contributors and integrators. Everything here is **pre-alpha P0
material**; the profile is a draft proposal, not yet a normative contract.

## Reading order

1. [Roadmap: version policy and phases](roadmap.md)
2. [Lean CodeAct read profile v1 (draft)](profile/v1.md)
3. [Architecture decision records](adr/README.md)
4. [P0 go/no-go spike preregistration](spike/p0-preregistration.md)

## Design proposals

- [Lean CodeAct read profile v1 (draft)](profile/v1.md)
- [Evals toolbox](evals.md)
- [Field observation](field-observation.md)
- [Skills and multi-harness integration](skills.md)
- [Blitz Memory reference server](blitz-memory.md)
- [Blitz Writes track (future, not v1)](writes/README.md)

## Decisions

- [ADR index](adr/README.md)
- [ADR 0001: Read path first; writes are a separate track](adr/0001-read-path-first.md)
- [ADR 0002: One trusted Rust core, thin hosts in four languages](adr/0002-trusted-rust-core.md)
- [ADR 0003: Aggressive version tracking behind explicit opt-in](adr/0003-version-policy.md)
- [ADR 0004: Independent supervisor owns program lifecycle](adr/0004-sandbox-supervisor.md)

## Contracts (draft)

- [Machine-readable spec and vectors](../spec/README.md)
- [Digest and numeric grammar v1](../spec/digest/v1.md)
- [P0 zero-token harness](../eval/p0/README.md)
- [Manifest generator crate](../crates/blitz-manifest/README.md)
- [Sandbox crate](../crates/blitz-sandbox/README.md)
- [MCP server crate](../crates/blitz-server/README.md)
- [Commerce demo server](../crates/blitz-commerce-demo/README.md)

## Plans and research

- [Roadmap](roadmap.md)
- [P0 spike preregistration](spike/p0-preregistration.md)
- [Frontier baseline, 2026-11 snapshot](frontier-2026-11.md)

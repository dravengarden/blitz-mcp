---
type: docs_index
description: Official documentation, guides, specifications, decisions, and SDK references for Blitz MCP.
---

# Documentation Index

Official documentation for contributors, integrators, and operators running Blitz MCP in production.

## Guides

1. [Quickstart Guide](guides/quickstart.md) — Define a manifest, generate declarations/help, wire `BlitzService` (stdio or HTTP), and execute programs.
2. [Sandbox & Architecture Guide](guides/architecture.md) — 3-isolate `workerd` runtime, `blitz-supervisor` delegated cgroup v2, seccomp-BPF denylist, pinned `bwrap` closures, HMAC Unix broker, and `RuntimePool`.
3. [Writes & Receipts Guide](guides/writes-and-receipts.md) — Idempotent single-action `execute`, composed staged atomic writes (`WriteSession`), taint-on-caught-refusal rollback, `OperationId`, and `receipt` reconciliation.
4. [Surface Customization & Migration Guide](guides/surface-and-migration.md) — `SurfaceConfig`, `DirectTool` shortcuts, `sdk_document` resources, dual-era MCP (`2026-07-28` + `2025-11-25`), and migrating legacy MCP servers.
5. [Packaging & Release Guide](guides/packaging-and-releases.md) — Publishing to crates.io, npmjs, PyPI, Go modules, Nix flake runtime bundles, and GitHub Releases.

## Specifications & Contracts

- [Lean CodeAct Profile v1](profile/v1.md)
- [Machine-Readable Spec & Test Vectors](../spec/README.md)
- [Digest & Numeric Grammar v1](../spec/digest/v1.md)
- [Writes Safety & Receipt Architecture](writes/README.md)

## Architecture Decision Records

- [ADR Index](adr/README.md)
- [ADR 0001: Read path first; writes are a separate track](adr/0001-read-path-first.md)
- [ADR 0002: One trusted Rust core, thin hosts in four languages](adr/0002-trusted-rust-core.md)
- [ADR 0003: Aggressive version tracking behind explicit opt-in](adr/0003-version-policy.md)
- [ADR 0004: Independent supervisor owns program lifecycle](adr/0004-sandbox-supervisor.md)

## Crates & Language Packages

- [Rust Facade (`blitz-mcp`)](../crates/blitz-mcp/README.md)
- [Rust Core (`blitz-core`)](../crates/blitz-core/README.md)
- [Manifest & Codegen (`blitz-manifest`)](../crates/blitz-manifest/README.md)
- [Program Sandbox (`blitz-sandbox`)](../crates/blitz-sandbox/README.md)
- [MCP Server (`blitz-server`)](../crates/blitz-server/README.md)
- [Commerce Demo (`blitz-commerce-demo`)](../crates/blitz-commerce-demo/README.md)
- [TypeScript SDK (`packages/ts`)](../packages/ts/README.md)
- [Python SDK (`packages/python`)](../packages/python/README.md)
- [Go SDK (`sdk/go`)](../sdk/go/README.md)

## Evals, Knowledge, Skills & Research

- [Pragmatic Toolkit & Optimization Plan](plan-pragmatic-toolkit.md)
- [Knowledge Base Index](../knowledge/INDEX.md) — Epistemic-tagged empirical findings (`surface-selection`, `turn-tax-and-payloads`, `discovery-and-prompt-cache`, `schemas-and-examples`, `anti-patterns`, `observation-and-ab-flywheel`).
- [Diagnosis-First Agent Skills](../skills/blitz-diagnose/SKILL.md) (`blitz-diagnose`, `blitz-design`, `blitz-eval`, `blitz-distill`).
- [Synthetic Replay Datasets](../eval/datasets/README.md) & zero-token replay / A/B harness (`eval/replay/runner.py`, `eval/native/ab_summary.py`, `tools/decision_rule_ab_v1.py`, `tools/measure_surface.py`).
- Field Observation & In-Situ A/B Tools (`tools/blitz_observe.py`, `tools/parse_transcripts.py`, `tools/insitu_ab.py`, `tools/scaffold_case.py`).
- [Roadmap & Version Policy](roadmap.md)
- [Evals Toolbox](evals.md) & [P0 Harness](../eval/p0/README.md)
- [Field Observation](field-observation.md)
- [Skills & Multi-Harness Integration](skills.md)
- [Blitz Memory Reference Design](blitz-memory.md)
- [P0 Preregistration](spike/p0-preregistration.md)
- [Frontier Snapshot (2026-11)](frontier-2026-11.md)

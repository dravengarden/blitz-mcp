# ADR 0005: Stateless protocol on official SDKs

Status: accepted for v2 ([plan D1–D4](../archive/plan-v2-modern-mcp.md)).

Supersedes [ADR 0002](0002-trusted-rust-core.md) and removes the v0.1
program supervisor from the v2 architecture
([ADR 0004](0004-sandbox-supervisor.md)).

## Context

MCP 2026-07-28 offers stateless discovery and standardized data,
workflow and alternate-result facilities. A forced tool surface and
a shared execution runtime would restrict adoption of those features
and duplicate functionality already owned by the language SDKs.

## Decision

Implement orthogonal server/client modules in TypeScript, Rust, Go and
Python on the official pinned SDKs. Ordinary application handlers use
standard MCP tool names chosen by the application. Use
`server/discover`, version and capabilities in each request's metadata
and strict modern HTTP/stdio; do not fork SDKs or implement the
historical initialization/session lifecycle.

The common contract is the released Blitz subset in
[spec](../../spec/README.md) and the executable
[conformance corpus](../../conformance/README.md). Require native module
behavior tests and actual loopback SDK interoperability, with
documented coverage limits. Domain modules compose independently
with SDK APIs.

## Consequences

Read-only services can use immutable data and scale without MCP
session affinity; stateful services explicitly supply their stores.
Security parity needs shared verification and review across four
implementations rather than reliance on one execution core. The
historical sandbox/custom manifest/write protocol remains available
only through a separately pinned v0.1 archive.

# Architecture decision records

The v2 architecture follows the approved
[modern MCP plan](../archive/plan-v2-modern-mcp.md). These records explain the
decisions and their consequences for contributors and integrators.

## Current (v2)

- [0005: Stateless protocol on official SDKs](0005-stateless-official-sdks.md)
- [0006: Explicit state, integrity and application authority](0006-explicit-state-and-integrity.md)
- [0007: Released default, isolated preview and evidence gates](0007-evidence-and-preview-gates.md)
- [0008: Opt-in CodeAct and broker modules outside the v2 core](0008-opt-in-codeact-and-broker.md)
- [0009: CodeAct first, on a composable base](0009-codeact-first.md)
- [0010: A portable CodeAct engine and a QuickJS runner](0010-portable-codeact.md)

## Historical (superseded for v2)

The earlier records concern the lean CodeAct profile, Rust core/sidecar,
sandbox and version policy of v0.1. Their original decisions remain on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/tree/release/v0.1/docs/adr)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).
They are not current v2 runtime guarantees.

- [0001: Read path first; writes are a separate track](0001-read-path-first.md)
- [0002: One trusted Rust core, thin hosts in four languages](0002-trusted-rust-core.md)
- [0003: Aggressive version tracking behind explicit opt-in](0003-version-policy.md)
- [0004: Independent supervisor owns program lifecycle](0004-sandbox-supervisor.md)

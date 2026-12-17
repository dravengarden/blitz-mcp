# ADR 0004: Independent supervisor owns program lifecycle

Status: historical (accepted for v0.1 on 2026-11-30; not a v2 runtime
component under [ADR 0005](0005-stateless-official-sdks.md)). Superseded by
[ADR 0008](0008-opt-in-codeact-and-broker.md).

The earlier CodeAct implementation used an independent execution
supervisor and containment policy to own program lifecycle and
deadlines. The original record is preserved on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/blob/release/v0.1/docs/adr/0004-sandbox-supervisor.md)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).

The v2 core does not ship a generated-code sandbox or reuse its safety
guarantees; ADR 0008 defines the opt-in modules. Any independent CodeAct or client-side PTC environment
needs its own reviewed execution and permission policy. The
optional CodeAct benchmark arm is a deterministic declarative cost
model, not a sandbox. MCP Apps additionally require a host-rendered
UI sandbox, which is a different boundary.

# ADR 0002: One trusted Rust core, thin hosts in four languages

Status: historical (accepted for v0.1 on 2026-11-30; superseded for v2 by
[ADR 0005](0005-stateless-official-sdks.md)).

The earlier architecture placed execution policy and sandbox
supervision in a shared Rust core, with embedded or sidecar host
adapters. The original record is preserved on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/blob/release/v0.1/docs/adr/0002-trusted-rust-core.md)
(tag [v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).

V2 instead uses independent, composable server/client implementations on
each language's official SDK. Shared schemas, semantic vectors, native
tests and a cross-language interop matrix check the common protocol
and policy contract. There is no Rust sidecar or mandatory execution
core for TypeScript, Go or Python.

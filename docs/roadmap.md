# Roadmap & Version Policy

## Version Policy

- `main` is the default branch and default install path; it tracks the latest released MCP specification (`2026-07-28`) alongside dual-era backwards compatibility (`2025-11-25` down to `2024-11-05`).
- Exact pins (lockfiles, Nix flake inputs, and shared `spec/vectors/`) gate every release across Rust, TypeScript, Python, and Go.

## Phase Status

| Phase | Status | Deliverables |
|---|---|---|
| **P0** | Done | Apache-2.0 repository, machine-readable tool schemas (`status`, `read`, `execute`, `receipt`), manifest schema, protocol-era table, error catalog, encoding & frame vectors, Python reference validator (`blitz_ref.py`), zero-token eval harness, and `blitz-gen` CLI. |
| **P1** | Done | Trusted Rust core (`blitz-core`: strict ingress/JCS/digests, HMAC frame protocol, run budgets, `writes` / `OperationId` / `ReceiptStore`), hardened `blitz-sandbox` (`blitz-supervisor` over delegated cgroup v2, seccomp-BPF denylist, pinned `bwrap` tool closures, 3-isolate `workerd` + `esbuild`, cooperative cancellation, `WriteSession` taint-on-caught-refusal rollback, concurrent `RuntimePool`), full `blitz-server` (`BlitzService`, `BlitzServer` over `rmcp` 3.12, transport-agnostic `jsonrpc::handle_jsonrpc`, `SurfaceConfig`, `DirectTool`, `sdk_document` resource, dual-era MCP), runnable `blitz-commerce-demo`, and Nix `blitz-runtime` / `blitz-supervisor-static` distribution. |
| **P1.5 (Multi-Language Packaging & Docs)** | Done | Top-level `blitz-mcp` Rust facade crate + crates.io metadata (`0.1.0`), zero-dependency TypeScript (`packages/ts`), Python (`packages/python`), and Go (`sdk/go`) packages verified against shared `spec/vectors/`, official user guides (`docs/guides/`), and multi-ecosystem CI/release workflows. |
| **P2** | Planned | Live L2–L4 multi-model evaluation benchmarks with statistical reporting, OpenTelemetry exporters, client transcript parsers (Claude Code, Codex, Antigravity), and Agent Skills for automated repo onboarding. |
| **P3** | Planned | Sidecar host bridge binaries for running `blitz-sandbox` directly from TypeScript/Python/Go servers without embedding Rust, plus formal TLA+ verification of distributed multi-replica write protocols. |

# Roadmap

## Version policy

- `main` is the default branch and default install path; it tracks the latest
  released spec and newest SDK releases. `next` tracks draft spec, SDK
  prereleases, conformance alpha and experimental extensions, and is reached
  only by explicit selection (branch checkout plus a `preview` feature flag
  that the build refuses to enable implicitly). Early adopters opt in explicitly.
- Dual-era support per the protocol-era table until consumers' clients have
  upgraded.
- Exact pins (lockfiles, Nix). Until L2 and L3 runners exist (P2),
  automated upgrade merges are frozen; upgrades are manual and gated on L0+L1.
  From P2 on, daily automated attempts merge only on L0+L1+L2 plus capped L3
  smoke, and releases additionally need the powered gate.

## Phases (v1)

| Phase | Deliverables |
|---|---|
| P0 | Apache-2.0 license, public skeleton; profile v1 with tool schemas, protocol-era table and canonical encoding vectors; manifest + reference generator; ADRs. **Go/no-go spike** ([preregistration](spike/p0-preregistration.md)). |
| P1 | Rust core with policy decision point, read scope kernel, budget reservation, frame protocol, sandbox with independent deadline supervisor and fenced reaping; optional `execute` pass-through; Rust and TS hosts; L0 + L1 gating on native Rust and the real TS sidecar; dual-era support |
| P2 | Evals L2–L4 with statistics, validation/holdout discipline and per-trial client sandboxes (powered release gate starts here); OTel; transcript parsers for Claude Code and Codex with coverage matrix; Blitz Memory (Rust, TS); local skills |
| P3 | Go and Python hosts (same kernel and vectors); parsers for Antigravity, Grok Build, DeepSeek harness, opencode; remote skills where clients demonstrably load them; Blitz Memory in Go and Python |
| P4 | Early adopters migrate production servers to `2026-07-28` on the toolkit; continuous field observation; deferred items (scratch shell, OpenAPI wrapper, quickjs fallback) only if benchmark results justify them |

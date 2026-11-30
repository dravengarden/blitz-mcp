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
| P0 | Done: Apache-2.0 license, public skeleton, draft profile with machine-readable tool schemas, manifest schema, protocol-era table, error catalog and vectors; reference digest validator and decision rule; zero-token harness (fixture, tasks, graders, statistics, power simulation); Rust workspace with the manifest validator and reference TS declaration/help generator (`blitz-gen`). Remaining: accept the profile (move from draft to normative), then go/no-go evidence via in-situ evaluation in adopters' work ([evals](evals.md#in-situ-evaluation)); the synthetic spike ([preregistration](spike/p0-preregistration.md)) is optional and deferred. |
| P1 | In progress — done: strict raw ingress and digests (agree with the reference on all encoding vectors), authenticated frame protocol with runners for all frame vectors, run budgets; sandbox with production mode (seccomp-BPF denylist installed by bubblewrap and verified in force at start-up; supervisor over a delegated cgroup with launch barrier and single verdict, three isolated workerd workers with trusted gateway and runner, bubblewrap with closure-limited mounts and egress denied, signed broker requests and replies with grammar and schema validation; tests cover the callback vectors, trusted-binding isolation, forged envelopes and error codes, schema/grammar refusals, busy-loop deadlines and call budgets, while several failure-mode gates remain provisional, see the sandbox README). MCP server (rmcp 3.12; `status`/`read`; both protocol eras, smoke-tested over stdio) and a runnable commerce demo. Remaining: consolidated sandbox review, Rust core with policy decision point, read scope kernel, budget reservation, frame protocol, sandbox with independent deadline supervisor and fenced reaping; optional `execute` pass-through; Rust and TS hosts; L0 + L1 gating on native Rust and the real TS sidecar; dual-era support |
| P2 | Evals L2–L4 with statistics, validation/holdout discipline and per-trial client sandboxes (powered release gate starts here); OTel; transcript parsers for Claude Code and Codex with coverage matrix; Blitz Memory (Rust, TS); local skills |
| P3 | Go and Python hosts (same kernel and vectors); parsers for Antigravity, Grok Build, DeepSeek harness, opencode; remote skills where clients demonstrably load them; Blitz Memory in Go and Python |
| P4 | Early adopters migrate production servers to `2026-07-28` on the toolkit; continuous field observation; deferred items (scratch shell, OpenAPI wrapper, quickjs fallback) only if benchmark results justify them |

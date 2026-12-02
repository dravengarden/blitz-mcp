---
id: anti-patterns
title: MCP Surface, Security, and Evaluation Anti-Patterns
direction: anti-pattern
confidence: provisional
sources:
  - eval/native/results/fs01-calibration.jsonl
  - eval/native/results/web01-batch-filter-live.jsonl
  - crates/blitz-server/tests/direct_surface.rs
  - spec/vectors/decision/ab_v1.json
model_and_client: "codex-cli 0.173.0 + gpt-6.2-sol; deterministic Rust & Python test suites"
workload_scope: "General MCP server design, direct-tool shortcuts, and agent benchmarking"
sample_size: "Diagnostic benchmark calibrations and deterministic regression suites"
order_and_cache_control: "Evaluated via deterministic unit/decision vectors and paired calibrations"
promotion_criteria: "Retain as provisional guardrails; upgrade individual empirical claims to validated only via powered decision_rule_ab_v1 go runs"
---

# MCP Surface, Security, and Evaluation Anti-Patterns

## 1. Forcing CodeAct onto Tiny Surfaces
Wrapping 2–4 simple read tools in a sandboxed CodeAct-only surface adds sandbox
boot overhead and 1–3 serial `help` turns with zero schema-size benefit. Use
`SurfacePreset::DirectOnly` until tool count, payload size, or fan-out justifies
a sandbox.

## 2. Treating Direct Tools as an Unhardened Fast Path
Bypassing raw-byte ingress checks (`duplicate_key`, `lone_surrogate`, `-0`,
`1.0` for `int53`), read budgets/deadlines, output validation, confirmation
gates, or live-grant post-revocation authorization on direct tools creates a
security hole. `DirectOnly` MUST enforce the exact same security boundary as
sandboxed execution.

## 3. Shipping Smoke Benchmarks as `go` Decisions
Treating `n=1` or single-family fixed-order runs as statistically conclusive
produces false wins driven by prompt-cache warmups and single-task luck. Always
classify underpowered runs as `diagnostic` via `tools/decision_rule_ab_v1.py`,
and keep dev vs. holdout families strictly separated in `eval/replay/runner.py`.

## 4. Micro-Optimizing Bytes at the Cost of Extra Turns
Adding filtering or planning turns to trim a few kilobytes of tool output
typically increases total token spend and wall-clock latency because each extra
LLM request re-processes the entire conversation prefix.

## 5. Logging Raw Tool Arguments or Free-Form Errors into Shared Telemetry
Writing literal search queries, file paths, or backend error strings into
telemetry pipelines leaks credentials and private customer data. Map every
telemetry dimension to bounded enums and drop untrusted text before export.

---
name: blitz-diagnose
description: Diagnose an MCP server's tool surface, wire footprint, discovery hops, turn tax, and failure modes before proposing changes.
---

# Blitz Diagnose

Use this skill first whenever auditing an existing MCP server or manifest for
token overhead, latency, or first-attempt tool-call errors. Do **not** jump
straight to CodeAct or tool rewrites without measuring first.

## Workflow

1. **Measure per-preset wire size and determinism** on the target manifest(s):
   ```bash
   python3 tools/measure_surface.py <path/to/manifest.json>
   ```
   Compare `DirectOnly`, `Hybrid`, and `CodeAct` `tool_count`, `wire_bytes`, and
   estimated tokens.
2. **Validate spec and manifest invariants**:
   ```bash
   python3 tools/check_spec.py
   ```
   If the repository uses `blitz-gen`, confirm declarations and revisioned help
   are current (`cargo run --bin blitz-gen -- <manifest.json> --out <dir> --check`).
3. **Run zero-token synthetic dev replay** (or wrap a live MCP server locally
   with `tools/blitz_observe.py` + `tools/parse_transcripts.py`) to inspect call
   counts, wire bytes, and independent `EffectMonitor` verdicts without leaking
   secrets:
   ```bash
   python3 eval/replay/runner.py --split dev
   python3 tools/blitz_observe.py wrap --output /tmp/blitz-tel.jsonl -- <mcp-cmd>
   python3 tools/parse_transcripts.py parse --client codex <transcript.jsonl>
   ```
   *(Never pass `--allow-holdout` during diagnosis or iterative tuning.)*
4. **Classify bottlenecks against the knowledge base** (`knowledge/INDEX.md`):
   - **Schema bloat**: `DirectOnly` `wire_bytes` large enough to dominate
     per-turn prefix cost -> consider `Hybrid` or `CodeAct` (`knowledge/surface-selection.md`).
   - **Discovery / turn tax**: `>= 2` serial `help` calls or small catalog
     (`<= 8` ops) wrapped in CodeAct -> switch to `DirectOnly` or add bounded
     handshake hints (`knowledge/turn-tax-and-payloads.md`,
     `knowledge/discovery-and-prompt-cache.md`).
   - **First-attempt argument failures**: missing runtime contract, `oneOf`
     strict-mode friction, or missing synthetic action examples -> check
     `knowledge/schemas-and-examples.md`.
5. **Output a concise diagnosis** citing observed metrics (`tool_count`,
   `wire_bytes`, `calls`, `response_bytes`, `monitor_ok`) and recommended next
   skill (`blitz-design` or `blitz-eval`).

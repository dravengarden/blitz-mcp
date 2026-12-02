---
name: blitz-design
description: Design and harden a Blitz MCP surface (DirectOnly, Hybrid, or CodeAct) with strict ingress, discovery authorization, and SDK wire parity.
---

# Blitz Design

Use this skill after `blitz-diagnose` to select or refactor a Blitz MCP server
surface while preserving full security and wire parity.

## Design Checklist

1. **Choose the smallest surface that fits the workload** (`knowledge/surface-selection.md`):
   - `SurfacePreset::DirectOnly` via `BlitzService::direct_builder(...)` for
     compact surfaces (`<= 8` ops, single-step reads/writes, zero sandbox
     dependency).
   - `SurfacePreset::Hybrid` when hot single-step shortcuts coexist with
     multi-step joins/aggregations or staged transactions.
   - `SurfacePreset::CodeAct` for large catalogs (`>= 16` ops) or heavy fan-out.
2. **Enforce uniform security invariants across Direct and CodeAct**:
   - Parse bounded raw wire bytes (`jsonrpc::handle_jsonrpc_bytes`) before JSON
     decoding so `duplicate_key`, `lone_surrogate`, `-0`, and numeric grammar
     checks apply identically.
   - Implement live-grant `ActionExecutor::authorize` (checked before
     claim/replay) and fail-closed `ActionExecutor::confirm` for
     `requires_confirmation: true` actions.
   - Require `operation` + `ReceiptStore` for `idempotent_by_scoped_id` actions;
     never swallow `commit`/`abort` errors (surface `ExecuteOutcome::Unknown`).
3. **Harden discovery and handshake hints** (`knowledge/discovery-and-prompt-cache.md`):
   - Attach `with_discovery_authorizer(...)` whenever operation visibility
     depends on caller `Grant` scopes.
   - On shared multi-tenant servers, expose only explicitly declared
     `with_public_topics(...)` in handshake hints; reserve grant-personalized
     hints for `with_isolated_session_binding(true)`.
4. **Verify wire parity & specs before evaluation**:
   ```bash
   python3 tools/check_spec.py
   python3 tools/measure_surface.py <path/to/manifest.json>
   cargo test -p blitz-server --no-default-features
   cargo test --workspace --all-features
   ```
   When changing client calls, verify TypeScript, Python, and Go SDKs use
   `callExactTool` / `call_exact_tool` / `CallExactTool` for direct tools and
   handle non-object `2025-11-25` replies cleanly.

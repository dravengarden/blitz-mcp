---
id: discovery-and-prompt-cache
title: Low-Hop Discovery with Prompt-Cache Stability and Multi-Tenant Isolation
direction: pattern
confidence: provisional
sources:
  - eval/native/results/web01-ablation.jsonl
  - eval/native/results/gh01-calibration.jsonl
  - crates/blitz-server/tests/direct_surface.rs
model_and_client: "codex-cli 0.173.0 + gpt-6.2-sol; deterministic Rust integration tests"
workload_scope: "CodeAct and Hybrid MCP servers exposing 2-50+ operations across single-tenant and multi-tenant sessions"
sample_size: "WEB-01 hint ablation n=1-2; deterministic server isolation tests"
order_and_cache_control: "WEB-01 hint runs single-repeat diagnostic; server tests deterministic"
promotion_criteria: "Powered >=5 independent task families x >=3 randomized repeats passing tools/decision_rule_ab_v1.py with verdict go"
---

# Low-Hop Discovery with Prompt-Cache Stability and Multi-Tenant Isolation

## Summary

Minimize discovery round-trips (target **0–1 hop**) without breaking prompt
caching or leaking restricted operations across tenants.

## Core Techniques

1. **Compact, Stable Handshake Hints**:
   - In `WEB-01`, adding a 17-token topic hint reduced `help` calls from `3 -> 1`
     and total tokens from `117K-134K -> 74.6K-90.2K` (diagnostic calibration).
   - On a **shared multi-tenant `BlitzService`**, only include explicitly
     declared `public_topics` (or generic guidance) in handshake `instructions`.
     Permit grant-personalized topic hints **only** on an authenticated,
     immutable, per-session isolated binding (`with_isolated_session_binding(true)`).
   - Never mutate tool order mid-session; keep `tools/list` deterministic across
     reconnects so prompt caches stay warm.
2. **Per-Operation Discovery Authorization Everywhere**:
   - Filter every discovery entry point — `tools/list`, `help("index")`,
     `help("<topic>")`, `help("sdk")`, `resources/read`, `invalid_help`
     suggestions, and preview `search:` / comma-batch selectors — through the
     caller's live `Grant` (`with_discovery_authorizer`).
   - Key cached help catalogs by `(manifest_revision, renderer_version, feature_flags, authorized_view_digest)` and reflect the view digest in
     `help_revision` so clients caching help by revision never serve stale
     cross-view schemas.
3. **Bounded Batch & Search Help (`preview`)**:
   - When multiple topics are needed up front, preview comma-batching
     (`help: "topicA,topicB"`, capped at 8 selectors and a strict serialized byte
     ceiling with deterministic `remaining` continuation) collapses 3–4 serial
     `help` turns into 1 bounded turn.
   - Gate hint syntax strictly on enabled build features — never advertise
     preview selectors in stable builds.

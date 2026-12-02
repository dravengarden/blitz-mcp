---
id: turn-tax-and-payloads
title: Turn Tax vs. Payload Compression
direction: pattern
confidence: provisional
sources:
  - eval/native/results/web01-batch-filter-live.jsonl
  - eval/native/results/fs01-calibration.jsonl
  - eval/native/results/gh01-calibration.jsonl
model_and_client: "codex-cli 0.173.0 + gpt-6.2-sol"
workload_scope: "Multi-turn agent sessions with ~10K-20K token conversation prefixes per request"
sample_size: "n=1-3 paired trials per case (diagnostic calibration)"
order_and_cache_control: "WEB-01 batch-filter run fixed order n=1; FS-01/GH-01 paired seeded"
promotion_criteria: "Powered >=5 independent task families x >=3 randomized repeats passing tools/decision_rule_ab_v1.py with verdict go"
---

# Turn Tax vs. Payload Compression

## Summary

In multi-turn coding and operational agent sessions, **every extra LLM turn
re-sends the full conversation prefix** (often 13K–20K input tokens plus 3–5s
wall-clock latency). Optimizing tool response payload bytes at the expense of
adding even 1–2 extra LLM turns is frequently net-negative.

## Observed Mechanism

- In `WEB-01` (`web01-batch-filter-live.jsonl`), prompting aggressive
  client-side filtering reduced observed tool result bytes by **80.4%**
  (37.6 KB -> 7.4 KB), yet increased model requests from **11 -> 14**, total
  tokens per verified success from **83.1K -> 102.3K**, and median wall-clock
  latency from **22.1s -> 34.9s**.
- In `FS-01` and `GH-01`, serial discovery (`help("index")` followed by 1–4
  topic `help` calls) added 3–5 full turns before the first real data read.

## Practical Guidance

1. **Count LLM requests first, wire bytes second**: Optimize for fewer model
   round-trips (0–1 hop discovery, batched reads, accurate first-attempt schemas)
   before micro-optimizing already-small JSON responses.
2. **Use CodeAct compression when it eliminates turns or megabyte dumps**:
   Folding 10 paginated fetches + join/filter into 1 sandboxed program turn saves
   both turns and tokens. Adding an extra planning/filtering turn to shrink a
   small 10 KB response does not.
3. **Never infer token savings from byte counts alone**: Always measure total
   tokens and all-trial spend per verified success across the full session.

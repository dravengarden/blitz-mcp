---
id: schemas-and-examples
title: Strict-Mode-Safe Schemas, Runtime Contracts, and Validated Synthetic Examples
direction: pattern
confidence: provisional
sources:
  - eval/native/results/web01-write-discovery.jsonl
  - spec/tools/read.json
  - spec/tools/execute.json
  - crates/blitz-manifest/src/lib.rs
  - crates/blitz-server/tests/direct_surface.rs
model_and_client: "codex-cli 0.173.0 + gpt-6.2-sol; deterministic Rust/TS/Python/Go schema & ingress tests"
workload_scope: "Tool definitions and revisioned help payloads for read and idempotent write operations"
sample_size: "WEB-01 write-discovery n=1-2 diagnostic; deterministic round-trip test matrices"
order_and_cache_control: "WEB-01 write-discovery fixed-order diagnostic; unit/integration matrices deterministic"
promotion_criteria: "Powered >=5 independent task families x >=3 randomized repeats passing tools/decision_rule_ab_v1.py with verdict go"
---

# Strict-Mode-Safe Schemas, Runtime Contracts, and Validated Synthetic Examples

## Summary

First-attempt tool-call errors are expensive because each failed call burns an
entire LLM turn plus error-recovery context. Clean schemas, explicit runtime
conventions, and validated synthetic examples eliminate avoidable schema retries.

## Concrete Practices

1. **State the Runtime Contract in `read` Description (`<= 160` chars)**:
   - Tell the model explicitly: `async` body with global `api`, `await` calls,
     `return` JSON, and revisioned `help`. Do not make the model guess the
     sandbox entry convention.
2. **Avoid Unnecessary `oneOf` in Mode-Specific Schemas**:
   - When a service only supports single-action `execute` (or only staged-write
     programs), project a single flat `type: "object"` JSON Schema with no
     `oneOf`.
   - On dual-mode tools (`read`, dual-mode `execute`), accept unambiguous
     explicit `null` on inactive mutually-exclusive fields so strict structured-output
     clients work cleanly, while deterministically rejecting two active modes,
     all-null calls, or unknown keys with `invalid_argument`.
3. **Include Validated Synthetic Action Examples in `help`**:
   - In `WEB-01` (`web01-write-discovery.jsonl`), exposing a concise write
     contract hint cut `execute` attempts from 11–12 (8–9 failures) to 3
     (0 failures) and tokens from 160.7K -> 76.2K. *(Caveat: the `direct` arm's
     allowlist hid `read`, so this demonstrates the cost of missing write-contract
     visibility rather than proving agents ignore an available `read(help)`.)*
   - Generate examples strictly from **synthetic placeholders** (never verbatim
     schema `examples`/`default`, which may contain adopter literals), honoring
     `numeric` grammars (`decimal_string`, `int53`), `minItems`, and valid
     `OperationId` syntax (`"op-example-1"`), and validate every example against
     the ingress/schema validator at manifest generation time.
4. **Enforce MCP `2025-11-25` Non-Object Output Rules**:
   - Omit `outputSchema` and `structuredContent` when a direct-read tool returns
     a bare JSON array or string; serialize the JSON value in `content[0].text`
     and decode it uniformly across Rust, TS, Python, and Go clients.

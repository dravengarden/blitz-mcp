---
name: blitz-distill
description: Distill sanitized, provenance-tracked MCP findings into knowledge/ entries and verify public-repo hygiene.
---

# Blitz Distill

Use this skill after completing a replay, calibration, or powered A/B evaluation
to record reusable findings in `knowledge/` without over-claiming or leaking
private information.

## Distillation Rules

1. **Sanitize first (public Apache-2.0 invariant)**:
   - Strip all private repository names, internal hostnames, tenant names,
     credentials, session IDs, and raw production transcripts.
   - Only cite public repository paths (`eval/native/results/...`,
     `eval/datasets/...`, `crates/...`) or public URLs.
2. **Assign honest epistemic frontmatter**:
   - `direction`: `pattern` | `anti-pattern` | `decision-guide`
   - `confidence`:
     - `hypothesis`: untested design intuition.
     - `provisional`: replay measurement, small-n calibration, or scoped
       external study (state exact caveats).
     - `validated`: **only** when backed by a powered multi-family A/B artifact
       passing `tools/decision_rule_ab_v1.py` with verdict `go`.
   - Always fill all provenance fields: `sources`, `model_and_client`,
     `workload_scope`, `sample_size`, `order_and_cache_control`, and
     `promotion_criteria`.
3. **Update `knowledge/INDEX.md`** with a concise link to any newly added entry.
4. **Run the automated knowledge & hygiene gate**:
   ```bash
   python3 tools/check_knowledge.py
   python3 tools/check_spec.py
   ```
   Fix every reported frontmatter, broken reference, or hygiene violation before
   committing.

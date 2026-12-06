# Knowledge frontmatter template

Example for a new hypothesis, with real local source paths:

```yaml
---
id: example-resource-policy
title: "Example bounded resource policy"
direction: decision-guide
confidence: hypothesis
sources:
  - spec/2026-07-28/core.schema.json
  - conformance/resources/vectors.json
model_and_client: "No live model; offline reference checker"
workload_scope: "Synthetic bounded note reads"
sample_size: "Zero live trials; specify exact deterministic cases"
order_and_cache_control: "Fixed fixture; no provider observations"
promotion_criteria: "Test the scoped contract; require powered randomized cache-controlled paired A/B with decision_rule_ab_v1 go for empirical gains"
---
```

The allowable directions are pattern, anti-pattern and decision-guide.
Confidence is hypothesis, provisional or validated. Record the actual
evidence source, not a placeholder asserting a powered study exists.
The chapter should include a mechanism, example, scope/limits, local
reproduction and a falsifiable claim or review test.

Every knowledge Markdown entry other than INDEX needs these keys and an
index listing. Recheck relative links when retiring a source. A
conformance schema or synthetic cost model is not evidence that a model
performed better. Prefer conservative tiers and state unknowns.

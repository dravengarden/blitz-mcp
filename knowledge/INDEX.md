# Blitz MCP Knowledge Base

This knowledge base distills empirical findings on MCP tool-surface design,
token efficiency, call correctness, discovery ergonomics, and evaluation
methodology.

## Epistemic Discipline

Every entry separates **pattern direction** (`pattern`, `anti-pattern`, or
`decision-guide`) from **confidence tier**:

| Tier | Meaning | Promotion Bar |
|---|---|---|
| `hypothesis` | Mechanistic expectation or early observation, not yet tested in paired trials. | Controlled paired smoke + replay verification -> `provisional`. |
| `provisional` | Supported by small-n paired calibrations, replay measurements, or scoped external studies with explicit caveats. | Powered multi-family A/B passing `tools/decision_rule_ab_v1.py` with verdict `go` -> `validated`. |
| `validated` | Confirmed across preregistered independent task families, randomized order, cache controls, and mandatory safety-monitor evidence. | Re-evaluate when model generation or MCP protocol era changes. |

Run `python3 tools/check_knowledge.py` to validate all frontmatter metadata,
index coverage, skill command references, and public-repo hygiene invariants.

## Entries

- [surface-selection.md](surface-selection.md) — Choosing `DirectOnly`, `Hybrid`, or `CodeAct` by tool count, payload shape, and fan-out profile (`decision-guide`, `provisional`).
- [turn-tax-and-payloads.md](turn-tax-and-payloads.md) — Why extra LLM turns usually dominate small payload-byte savings (`pattern`, `provisional`).
- [discovery-and-prompt-cache.md](discovery-and-prompt-cache.md) — Eliminating multi-hop serial `help` loops while preserving prompt-cache stability and multi-tenant isolation (`pattern`, `provisional`).
- [schemas-and-examples.md](schemas-and-examples.md) — Strict-mode-safe schemas, runtime contract descriptions, and validated synthetic examples (`pattern`, `provisional`).
- [anti-patterns.md](anti-patterns.md) — Recurring MCP surface, schema, and evaluation anti-patterns (`anti-pattern`, `provisional`).
- [observation-and-ab-flywheel.md](observation-and-ab-flywheel.md) — Zero-leakage field observation, 0-token replay gates, session-unit in-situ A/B, and cluster-bootstrap `decision_rule_ab_v1` evaluation (`pattern`, `provisional`).

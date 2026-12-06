---
name: blitz-distill
description: Convert reviewed synthetic MCP v2 tests and scoped evidence into an indexed knowledge entry with honest confidence, reproducible sources and explicit promotion criteria.
license: Apache-2.0
---

# Distill evidence, not anecdotes

Use after a contract change, synthetic benchmark or independently reviewed
study to update a design recommendation. A passing test and a validated
empirical recommendation are different things.

## Procedure

1. Identify the proposition, scope, baseline, metric and evidence kind
   (normative profile, deterministic fixture, actual native/interop test,
   model-free estimate or empirical study). Check the source revision
   and exactly what ran. A dry run, SDK label or policy-test vector is
   not a measured agent outcome.
2. Use an existing chapter in `knowledge/INDEX.md` wherever possible.
   Preserve its role in the eight-chapter book. Update only the supported
   mechanism, worked example, limitations and verification commands.
   Retire obsolete v0.1 paths rather than carrying their empirical
   numbers into the v2 profile.
3. Keep all ten required frontmatter keys (see
   [the frontmatter template](references/frontmatter-template.md)).
   Use a stable ID, human-readable title, direction and confidence
   independently; identify actual model/client or explicitly "no live
   model", workload, sample, order/cache controls and promotion test.
   List only extant local paths (from root) or appropriate public
   primary sources. A policy filename is not proof of a powered run.
4. Assign hypothesis for mechanisms/draft expectations; provisional for
   scoped deterministic or underpowered findings with caveats.
   Validated requires actual powered, preregistered paired evidence
   passing `decision_rule_ab_v1` with verdict go and safety evidence.
   No current v2 deterministic fixture is such evidence.
5. Explain why the pattern may work, when it fails, and a public
   synthetic reproduction. Count bytes as bytes, estimates as estimates,
   and actual usage only when measured. Never infer agent support or
   success from the illustrative client matrix. Say what would change
   the recommendation.
6. Remove private data before authoring a public document. Do not copy,
   redact-and-republish, or transform actual transcripts into fixtures;
   author a new synthetic case that exercises the invariant. Keep any
   private study artifacts and raw logs outside the repository.
7. If editing an authorized checkout, update the index and relevant
   outline links, and run both validators below. Otherwise deliver
   an evidence-scoped draft and list the checks still needed.

## Local validation

```sh
nix develop --no-update-lock-file -c python3 tools/check_knowledge.py
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
```

The first checks metadata, source paths, skill references and hygiene,
not the truth of every claim. The second checks the contract, locked
fixtures and generated Skills manifests. Consult `knowledge/INDEX.md`
and `tools/decision_rule_ab_v1.py` for the tier/policy. Never assume
a repository path is readable over MCP: only use verified bundle
references, available authorized sources, or an actual local checkout.

## Output

Return the scoped finding, confidence with justification, exact source
paths/revision and sample, caveats, promotion criteria and validation
results (or a draft if not editing). Do not publish private information
or label unpowered/unknown results validated.

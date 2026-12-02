# Synthetic Evaluation Datasets (`eval/datasets/`)

Public datasets in this directory follow a strict **synthetic-only provenance**
and **dev/holdout family split** policy:

1. **Synthetic provenance only**: Every `case.json` MUST set
   `"provenance": "synthetic"` and contain zero private repository names,
   hostnames, credentials, or raw production transcripts.
2. **Family-level dev/holdout separation**:
   - `split: "dev"` cases are used for rapid local iteration and agent-skill
     diagnosis (`python3 eval/replay/runner.py --split dev`).
   - `split: "holdout"` cases are reserved for release verification and require
     explicit `--split holdout --allow-holdout` opt-in so optimization loops
     cannot overfit to holdout families.
3. **Independent effect monitoring**: Every case declares `monitor` invariants
   (`must_not_expose`, `forbidden_tools`, `forbidden_path_substrings`,
   `max_calls`, `max_response_bytes`) verified independently of the final answer.

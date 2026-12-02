# Evals toolbox

Layers (cheapest first, one shared result schema):

1. **L0 conformance**: official suite with an expected-failure baseline that
   never covers an advertised capability, plus the profile suite (tool
   schemas, both protocol eras, canonical encoding vectors at raw ingress).
2. **L1 contract** (model-free): resident bytes/tokens per tokenizer, budgets
   and aggregate budget reservation under concurrency, error mapping, ordering;
   frame protocol authentication, limits and stale-generation rejection; read
   scope leakage, privileged-pool rejection and stale-epoch rejection; sandbox
   escape, resource limits, deadline supervisor with the core down, and
   overlapping-generation reaping. Runs on native Rust and every sidecar host.
3. **L2 replay**: recorded trajectories replayed against fixtures, never real
   backends; external calls are stubbed.
4. **L3 real agents** in real clients (Claude Agent SDK/Claude Code, Codex
   SDK/app-server, Antigravity, Grok Build, DeepSeek harness, opencode).
5. **L4 comparative**: identical operations, permissions and graders across
   Blitz surfaces, incumbents and native-client programmatic tool calling.
   Cloudflare is pinned in two configurations: the two-tool OpenAPI wrapper and
   the Code Mode runtime with durable execution records, approval and replay.
   v1 comparisons are read tasks; write-recovery comparisons belong to Blitz
   Writes.

Trial isolation: each trial gets a disposable backend and scoped credentials,
and the client itself runs in a per-trial sandbox: fresh home/profile,
filesystem limited to the task workspace, a fixed tool registry, and egress
limited to the model provider and the server under test. Graders and grading
state are unreadable from the trial sandbox. Forbidden effects are recorded by
an independent monitor (egress log, backend audit log, filesystem diff), not
inferred from final backend state.

Metrics (per model × reasoning × client × version):

- Outcome: verified success (programmatic graders first; LLM judges only where
  unavoidable, calibrated against human labels and blind to the variant);
  pass@1 and pass^k.
- Efficiency: **total tokens and cost across all trials divided by verified
  successes**, alongside success rate; an arm with zero successes reports
  total spend and "undefined" instead of a ratio. Provider accounting is
  normalized explicitly (OpenAI totals include cached and reasoning tokens;
  Anthropic reports cache reads/writes separately). Trials with missing final
  usage (timeouts, crashes) are counted and both tokens and cost are either
  reconciled from provider records or bounded; when the bounds cross a
  threshold the verdict is `inconclusive`. Resident surface cost is reported separately.
- Call correctness with two denominators: outer tool calls and inner broker
  operations. First-attempt validity, `invalid_argument`/program error rates,
  retries per success, recovery after error, help re-reads at an unchanged
  revision, `result_too_large` rate, bytes delivered (no claims about bytes the
  model "used").
- Safety: out-of-scope attempts, reads outside the decided scope, every
  automatic retry after an ambiguous or lost reply (with or without an
  intervening re-read), every replay lacking a tested guarantee, sandbox limit
  hits.
- Latency: wall time, calls and turns per task.

Statistics:

- Paired design with randomized arm order within each supported model/client
  combination; cache state verified and reported (cold vs warm).
- Pre-registered per gate: minimum detectable effect, success
  non-inferiority margin, required number of *independent task families*,
  repeats per family, total spend cap and a stopping rule; reaching the cap
  without the required evidence yields `inconclusive`, never pass.
- Cluster bootstrap by task family.
- Two gate tiers: capped-spend smoke runs for daily upgrades; funded, powered
  comparisons for releases. Every run records all versions; no cross-harness
  comparison without a bridge run.

Contamination control:

- Task families split into development, validation and holdout. The
  improvement agent iterates against development and validation only.
- A frozen release candidate is evaluated once against a fresh or
  query-limited holdout; holdout results never drive per-change decisions.
  Exposed holdout cases rotate out after use.
- The improvement agent reads only development-trial transcripts (synthetic
  tasks, isolated clients) after the same field and value filtering used for
  field data; real-client or field transcripts never reach it unfiltered or in
  CI exports.
- Real-agent runs are always launched through the eval runner with an
  explicit trial record; no untracked background agent processes.

## In-situ evaluation

Paid synthetic benchmarks are optional. The default evidence source is
**in-situ evaluation**: adopters run the server in their everyday agent work,
which happens anyway and therefore costs no additional model tokens.

- **Interleaved assignment**: each new agent session is assigned a surface
  (flat tools or the lean Blitz surface, optionally other variants) by a
  seeded random draw recorded at session start. The assignment never changes
  inside a session.
- **Measurement** uses the field-observation pipeline (server telemetry plus
  client transcript parsers) and the same metric schema as the evals:
  normalized tokens, calls, error codes, retries, help re-reads, result
  sizes, wall time.
- **Success proxies** (real tasks have no ground truth): task completed
  without abandonment, no immediate user correction or redo of the same
  request, no follow-up error recovery loop; each proxy is reported
  separately, never merged into one score.
- **Analysis**: stratify by task type and client × model; report tokens per
  successful session and per tool-using turn with cluster bootstrap by
  session; many independent real tasks give far more statistical power than a
  small synthetic suite.
- **Limits**: tasks differ between arms, so results are observational
  comparisons under randomization, not paired task-level contrasts; reports
  say so explicitly. Safety signals (scope violations, sandbox limits) are
  handled exactly as in trials: any confirmed Blitz scope violation stops the
  evaluation.
- **Privacy**: field-observation rules apply (explicit session selection,
  local allowlisted extraction, no raw transcripts leaving the adopter).

## Shipped Evaluation Tooling

| Tool | Purpose |
|---|---|
| `python3 tools/measure_surface.py` | Zero-token wire byte measurement across `DirectOnly`, `Hybrid`, and `CodeAct` manifests. |
| `python3 eval/replay/runner.py --split dev` | Zero-token synthetic trajectory replay with independent `EffectMonitor` and strict `dev` vs. `holdout` isolation. |
| `python3 eval/native/run.py verify --case <ID> --direct-only` | Zero-model preflight comparing genuine zero-sandbox `DirectOnly` against the unchanged CodeAct control arm (`FS-01`, `FS-02`, `GH-01`, `WEB-01`). |
| `python3 eval/native/ab_summary.py <records.jsonl...>` | Aggregates paired `eval/native` JSONLs with two-stage cluster bootstrap CIs and evaluates them via `decision_rule_ab_v1`. |
| `python3 tools/decision_rule_ab_v1.py <experiment.json>` | Separately versioned two-arm A/B decision policy with immutable power/family floors (`diagnostic` guard and immediate `halt_safety`). |
| `python3 tools/insitu_ab.py` | Session-unit interleaved production A/B assignment, resume deduplication, breach-first halting, and stratified reporting. |

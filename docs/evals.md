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

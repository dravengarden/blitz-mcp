# Blitz MCP Pragmatic Toolkit & Continuous Optimization Plan

Status: **Revision 2 (post Astra Max design review `call-bf18ac03f9a5bd6598c53d4c`)**  
Target branch: `next`

---

## 1. Problem Statement & Empirical Baseline

Blitz MCP currently positions itself primarily as a "replace flat MCP tools with 4 CodeAct tools" framework (`status`, `read`, `execute`, `receipt`). Checked-in calibration runs in `eval/native/results/` and external benchmarks reveal three structural issues:

1. **Surface-to-workload mismatch on small or single-step surfaces**:
   - In `FS-01` (2 operations, 6 files) and `FS-02` (2 operations, 19 files), official Filesystem MCP completes in **4 model requests / 54.7K–61.6K tokens**, whereas canonical Blitz takes **7 model requests / 93.8K–106.9K tokens** (+57%–74%) because 3 `help` calls (`other`, `index`, `fixture`) add 3 full LLM round-trips (~13K–15K input tokens each).
   - External single-step Code Mode vs. Tool Calling evaluations interpolate a crossover around ~16 tools for single-step lookups (chain/fan-out tasks show no single universal tool-count threshold and depend on payload size and iteration count).
2. **Discovery, schema, and direct-path friction inside Blitz**:
   - **Multi-hop serial `help`**: `help_instructions()` defaults to off (`help_hints: false`) and only recommends `help="index"` followed by `help="<topic>"`. In `GH-01`, canonical Blitz spends **5 `help` calls** (`other`, `index`, `actions`, `pulls`, `repos`); even `compact` spends 3.
   - **Turn tax vs. payload compression**: In `WEB-01` (`web01-batch-filter-live.jsonl`), prompting aggressive client-side filtering cut observed program result bytes by **80.4%** (37.6 KB -> 7.4 KB), yet increased model requests (**11 -> 14**), total tokens/success (**83.1K -> 102.3K**), and median latency (**22.1s -> 34.9s**). Reducing bytes at the cost of extra LLM turns is net-negative.
   - **Missing runtime contract & contract visibility**: `spec/tools/read.json` omits the runtime convention (`api`, `async` function body, `return` JSON). In `WEB-01` (`web01-write-discovery.jsonl`), adding a concise write contract hint to the direct-read arm (whose allowlist exposed `queue_open` + `execute` without `read`) reduced `execute` attempts from **11–12 (8–9 failures)** to **3 (0 failures)** and tokens from **160.7K -> 76.2K**. (Note: because `read` was hidden by that arm's allowlist and 7 of 8 errors fell into the `other` bucket, this shows the cost of missing write-contract visibility rather than proving agents ignore an available `read(help)`.)
3. **Hard sandbox & security gaps on the Direct path**:
   - `blitz-server` and `blitz-mcp` unconditionally compile `blitz-sandbox`, `BlitzService::builder` mandates a `RuntimeBackend`, and `tools_json_for_grant` unconditionally exposes `read`.
   - Crucially, the existing direct-tool path (`execute_direct_tool` / `execute_single_action`) currently lacks full security, ingress, budget, confirmation, and replay-safety parity with the sandboxed broker path.

---

## 2. Strategic Repositioning: Pragmatic MCP Performance Toolkit

Reposition Blitz MCP as a **pragmatic, evidence-driven MCP engineering toolkit** built as a 4-layer flywheel:

```
  [1. Composable MCP Runtime]  (DirectOnly | Hybrid | CodeAct — ONE shared security/ingress/budget core)
              │
              ▼
  [2. Observation & Synthetic] (Bounded-enum telemetry + local transcript parsers -> reviewed synthetic datasets)
              │
              ▼
  [3. Replay & A/B Engine]     (L1/L2 0-token replay gate -> diagnostic smoke -> powered paired / in-situ A/B)
              │
              ▼
  [4. Knowledge & Skills]      (Provenance-tracked patterns/anti-patterns + diagnosis-first agent skills)
              │
              └───────────────────► drives iterative surface, schema & prompt improvements
```

**Public-repo hygiene invariant (all artifacts)**: Blitz MCP is an Apache-2.0 public repository. Every published file—code, docs, `knowledge/`, `skills/`, prompts, fixtures, and graders—MUST contain zero private project names, hosts, downstream inventories, credentials, or raw/non-synthetic production data. Production observations remain local under retention limits; public datasets require separately reviewed **synthetic** provenance.

---

## 3. Detailed Architecture Plan (Incorporating Design Review Findings)

### Pillar 1: Hardened, Composable Surface & Shared Execution Core

#### 1.1 True Zero-Sandbox Direct Mode & Source Compatibility (`blitz-core`, `blitz-server`, `blitz-mcp`)
- **Move portable dispatch types out of `blitz-sandbox`**:
  - Move `Grant`, `Handler`, `CallContext`, `CallOutput`, and `RunLimits` (or define them in `blitz-core` / a lightweight `blitz-dispatch` module) and re-export them from `blitz-sandbox` and `blitz-mcp` so existing callers remain 100% source-compatible.
  - Feature-gate `sandbox` in `blitz-server` and `blitz-mcp` (enabled by default in the facade to preserve existing builds; disabled via `--no-default-features` for true zero-sandbox `DirectOnly` binaries that compile and run without `workerd`, `bwrap`, or `blitz-supervisor`).
- **Source-compatible builder & presets**:
  - Do **not** add breaking fields to existing `SurfaceConfig` struct literals; place new surface presets and optional runtime controls on `BlitzServiceBuilder` (e.g., `.with_preset(SurfacePreset::DirectOnly | Hybrid | CodeAct)`, `.with_codeact_read(bool)`, `.with_execute(bool)`, `.with_receipt(bool)`, `.with_status(bool)`), plus `BlitzService::direct_builder(manifest, handler, limits, grants)` with `runtime: Option<RuntimeBackend> = None`.
- **Single Capability Table & Collision Rejection (at `build()` time)**:
  - Reserve all resident tool names (`status`, `read`, `execute`, `receipt` and their `tool_prefix`-prefixed forms) against `DirectTool` names; reject collisions at `build()` / manifest validation time so disabling a resident tool (like `receipt`) can never route a stale poll to a direct action of the same name.
  - Derive `tools/list`, `status`, handshake hints, and tool dispatch from **one unified capability table** for the active `Grant` and enabled backends.
  - Fail closed on impossible configurations at `build()` time (e.g., `WriteSessionFactory` without `RuntimeBackend` cannot advertise staged-program writes; `DirectOnly` with an action lacking a `direct_tool` either fails `build()` or explicitly requires opting into `execute`, never silently enabling generic `execute`).

#### 1.2 Airtight Security, Ingress, Budget & Idempotency Parity on Direct Tools
Before promoting `DirectOnly` as a first-class preset, close every parity gap between the direct path and the brokered sandbox path:

1. **Raw-byte ingress validation BEFORE transport JSON decoding**:
   - Both `jsonrpc::handle_jsonrpc` and `rmcp` transport adapters must bound and validate raw wire bytes through `blitz-core::ingress` *before* deserializing into `serde_json::Value` (preserving duplicate-key, lone-surrogate, depth, byte-cap, and numeric-grammar checks), carrying validated arguments into dispatch.
   - Run `spec/vectors/encoding/v1.json` through both transports on both direct and CodeAct routes.
2. **Shared sandbox-free read admission, budget, settlement & output validation**:
   - Extract a shared read pipeline (used by both brokered program callbacks and `execute_direct_tool`) that enforces:
     - `Handler::authorize` intersected with the live `Grant` snapshot;
     - per-operation deadline (`timeout_ms`) with hard cutoff on late responses;
     - aggregate/per-call row, byte, and in-flight capacity reservation & settlement;
     - `result_too_large` caps and output schema validation *before* releasing `out.value`.
3. **Replay-safe writes, post-revocation authorization, and confirmation enforcement**:
   - **Replay safety**: For any action advertised as replay-safe / idempotent, require a valid caller `operation` (`OperationId`) and an active durable `ReceiptStore` (a `ReceiptResolver` alone cannot deduplicate writes); never silently skip claiming or swallow receipt-commit errors after an executor succeeds (surface `outcome: "unknown"` with recovery guidance if commit persistence fails, or couple effect + receipt atomically in the executor/store).
   - **Post-revocation disclosure prevention**: Authorize both target access AND disclosure of any stored receipt `value` against the caller's live `Grant` *before* claim, `AlreadyCommitted` replay, or `receipt` lookup. Keep the deduplication fingerprint key stable across `grant.revision` changes so a grant revocation or refresh never permits a second execution of the same `operation`.
   - **Confirmation enforcement**: Require explicit write authorization and confirmation proof for the actual target at admission whenever `action.requires_confirmation == true`; fail closed (refuse before dispatch) when no confirmation flow is configured/satisfied. Derive tool `annotations` (`idempotentHint`, `destructiveHint`) strictly from the adapter's proven guarantee rather than static defaults.
4. **Direct-action wire contract & recovery envelope**:
   - Reserve `operation` (reject manifests declaring a business input property named `operation` on a direct action, or wrap business arguments cleanly) so business fields are never silently stripped.
   - Advertise the **actual** wire output envelope (`{outcome, value?, receipt?, error?, domain?}`) in `DirectTool` `outputSchema` (matching MCP `outputSchema` rules), include the recovery `domain` in discovery/error metadata, and keep `receipt` resolution enabled whenever outstanding writes exist.

#### 1.3 Canonical Input Schema, Provider Projection & Multi-Language Wire Parity
- **Do not blindly replace `oneOf` with an all-optional flat object**:
  - An all-optional object weakens local client validators (admitting `{}` or mixed `{program, help}`) and breaks OpenAI strict function schemas (which require all declared properties and emit explicit `null` for unused keys, whereas Blitz currently dispatches by key presence and rejects mixed keys even when `null`).
  - **Solution**:
    1. Keep an exact canonical input contract in `spec/tools/` (recording exact valid modes and mutual exclusions).
    2. Derive mode-specific schemas dynamically in `tools_json_for_grant` (e.g., action-only `execute` or program-only `execute` emits a single flat `type: "object"` without `oneOf`; never index hardcoded `oneOf[0/1]`).
    3. Where a single tool has multiple modes (`read`: `program` vs `help`; dual-mode `execute`), test and support a strict-mode-compatible projection (ignoring explicit `null` on inactive mutually-exclusive fields *only* where unambiguous, while still rejecting two non-null modes or all-null calls with deterministic `invalid_argument`).
    4. Exercise accepted & rejected matrix tests across: action-only, program-only, dual-mode, `code`-alias, and explicit-null strict payloads.
- **Tool description & spec gate (`tools/check_spec.py`)**:
  - Upgrade `read.json` description (<= 160 chars) to state the runtime contract (`api`, `async` body, `return` JSON, revisioned help), keeping stable builds strictly aligned with enabled features (never advertising preview-only syntax on non-preview builds).
  - Fix `tools/check_spec.py` blind spots: compare **all** packaged spec files (`status.json`, `read.json`, `execute.json`, `receipt.json`, `errors.json`), keep the historical 3-tool resident budget (`<= 4096` bytes), and add a separate per-preset measurement script for client-serialized tools + instructions across reconnects.
- **Multi-language SDK wire parity (`packages/ts`, `packages/python`, `sdk/go`)**:
  - Add exact-wire-name tool invocation (do not auto-prefix non-resident `DirectTool` names).
  - Align optional `domain` handling on `execute` across Rust, TS, Python, and Go.
  - Handle non-object direct read results (bare arrays/strings in FS/GH) per MCP era (`2025-11-25` requires `structuredContent` to be a JSON object or omitted; wrap or adjust Go/TS/Py decoders accordingly) and add cross-era round-trip tests in all three SDKs.

#### 1.4 Grant-Authorized, Budgeted 0–1 Hop Discovery & Validated Examples
- **Per-operation discovery authorization everywhere**:
  - Add per-operation `Grant` authorization *before* matching, counting, suggesting, or rendering across **every** discovery path: `help(index)`, `help(<topic>)`, `help(all|sdk)`, `help(search:...)`, `resources/read`, and `tools/list`.
  - Key cached help views by `(authorized_view_digest, renderer_version, feature_flags)` rather than manifest revision alone.
- **Multi-tenant & prompt-cache safe handshake hints**:
  - Because a shared `BlitzService` instance can serve multiple tenants and `rmcp::get_info()` has no per-request grant, default shared handshake `instructions` to **explicitly public** manifest topics/selectors or generic guidance only.
  - Permit grant-personalized topic prefixes **only** on an authenticated, immutable, per-session isolated binding.
  - Gate generated hint syntax strictly on active features (e.g., only advertise comma batching or exact selectors when enabled) and respect reserved-topic aliases (`index`, `all`, `sdk`).
- **Budgeted multi-topic & search `help` (`preview` on `next`)**:
  - Define explicit **request** (max 8 selectors), **rendering-work**, and **serialized-response byte ceilings** (accounting for both text and structured JSON-RPC copies) with deterministic continuation cursors/tokens when truncated.
  - On `invalid_help`, return bounded suggestions strictly filtered to the caller's authorized operations/topics.
- **Validated synthetic examples (`blitz-manifest`)**:
  - Generate action/read examples **only** from approved synthetic placeholders (never verbatim schema `examples`/`default`, which may contain adopter literals) while honoring the complete operation contract (`op.numeric` grammars like `decimal_string` / `int53`, `minItems`, `pattern`, and `OperationId` valid charset such as `"op-example-1"`).
  - Validate every generated example end-to-end against the enabled route's actual parser and ingress validator during manifest build/test; omit an example if no bounded valid payload can be synthesized.
- **Standalone `discover` tool revisit trigger**:
  - Defer adding a separate `discover` tool until we have properly classified telemetry: define an explicit eligible-attempt denominator (excluding arms where `read` is hidden by allowlist), correlate contract exposure with classified first-attempt argument errors (not unattributed `other` buckets), and test a hint-only control before introducing an extra resident tool.

---

### Pillar 2: Provenance-Tracked Knowledge Base (`knowledge/`) & Diagnosis-First Skills (`skills/`)

#### 2.1 Evidence-Disciplined Knowledge Base (`knowledge/`)
- Layout: `knowledge/INDEX.md` + focused entries (`surface-selection.md`, `turn-tax-and-payloads.md`, `discovery-and-prompt-cache.md`, `schemas-and-examples.md`, `anti-patterns.md`).
- **Strict Epistemic Frontmatter** (enforced by `tools/check_knowledge.py`):
  - Separate **pattern direction** (`pattern` | `anti-pattern`) from **confidence tier** (`hypothesis` | `provisional` | `validated`).
  - Every claim MUST record per-claim provenance: `sources`, `model_and_client`, `workload_scope`, `sample_size`, `order_and_cache_control`, and `promotion_criteria`.
  - Promotion to `validated` requires an applicable controlled comparison passing the statistical decision policy; external studies (e.g., single-step ~16-tool crossover interpolation; tool-definition `input_examples` benchmarks) and small-n calibrations (`FS-01`, `GH-01`, `WEB-01`) stay tagged `provisional` with exact scope caveats (never over-claiming chain-task thresholds or transferring tool-definition results directly to help payloads without testing).
- **Repo-wide hygiene gate (`tools/check_knowledge.py` / CI)**:
  - Scan ALL published artifacts (`knowledge/`, `skills/`, `docs/`, `eval/` prompts/graders/fixtures) for forbidden private identifiers, hostnames, credentials, and non-synthetic transcript fragments.

#### 2.2 Diagnosis-First Skills (`skills/`)
- Author local Agent Skills (`blitz-diagnose`, `blitz-design`, `blitz-eval`, `blitz-distill`) wired to the actual delivered replay/report tooling (see Phase sequencing below so skills never reference unbuilt commands).

---

### Pillar 3: Privacy-Safe Observation, Synthetic Datasets & Statistically Sound A/B Engine

#### 3.1 Bounded-Enum Telemetry & Transparent Observer (`blitz-observe`)
- **Zero-leakage telemetry schema**:
  - Map all free-form/external fields (`help_topics`, search terms, wrapped third-party tool names, revisions, error strings) to **approved bounded identifiers / enum buckets** before writing to JSONL or OTel sinks (drop literal search strings and untrusted error messages entirely).
  - Test unknown tool names, invalid selectors, error paths, and exporter failures with synthetic secret-injection fixtures to prove zero secret leakage.
- **Transparent stdio MCP wrapper (`blitz-observe wrap -- <cmd>`)** + **local allowlisted transcript parsers** (Codex, Claude Code, Antigravity) kept strictly local under explicit retention limits.

#### 3.2 Synthetic-Only Public Datasets & Fast Replay Gate (`eval/datasets/`)
- Public dataset contract requires **reviewed synthetic provenance** (`case.json`, synthetic `fixture/`, `prompt.md`, deterministic `grader.py`, plus development vs. holdout family split).
- Upgrade the fast L1/L2 gate *before* Phase 2's `blitz-eval` skill depends on it:
  - Synthetic trajectory replay against resettable fixture state;
  - Independent effect monitor checks (verifying no forbidden intermediate side effects occurred);
  - Strict family-level development vs. holdout separation so skills/agents cannot overfit to release holdout families.

#### 3.3 Statistically Sound A/B Policies (`tools/decision_rule.py` + `eval/native/run.py`)
- **Never let 1-family smoke runs output `go`**:
  - Mark smoke runs strictly `diagnostic` (reporting directional signals and catching regressions/errors only).
  - Require a preregistered minimum independent task-family count, target statistical power, randomized/balanced arm ordering, explicit cache-state controls, and stopping rules before emitting `go` / `redesign`.
- **Separately versioned two-arm A/B decision policy (`decision_rule_ab_v1`)**:
  - Keep P0's 3-arm `tools/decision_rule.py` untouched for `spec/vectors/decision/v1.json`.
  - Add a separately versioned 2-arm (`baseline` vs. `candidate`) policy that explicitly validates: all planned `client x model` cells present, matched repeats per family, mandatory safety monitor evidence, explicit superiority/non-inferiority margins, and all-trial spend per verified success — backed by dedicated decision vectors covering missing usage, zero successes, missing cells, and budget exhaustion.
- **Unit-consistent In-Situ Production A/B**:
  - Enroll eligible sessions via seeded random assignment *before* outcomes, fixed for the entire session lifetime and carried via authenticated routing (never per-connection, which drifts on reconnect and violates MCP `2026-07-28` tool-list stability).
  - Join server telemetry and local client transcripts only on local opaque IDs; deduplicate resumes; report coverage gaps and success proxies separately; analyze at the randomization unit (session cluster); halt immediately on any confirmed safety breach.

---

## 4. Re-Sequenced Phased Rollout & Verification Gates

| Phase | Scope | Concrete Deliverables | Mandatory Gates |
|---|---|---|---|
| **Phase 1A** | Security & Zero-Sandbox Foundation (`next`) | Portable dispatch types + feature-gated `sandbox`; `BlitzService::direct_builder` & single capability table; reserved-name checks; raw-byte ingress before transport decode; shared sandbox-free read admission/budget/output-validation; replay-safe direct writes, live-grant post-revocation auth, confirmation enforcement, and accurate direct-action envelope `outputSchema`. | `cargo test --workspace --all-features`; `cargo test -p blitz-server --no-default-features` (true zero-sandbox build + runtime test without sandbox binaries); raw-ingress vectors on both transports; concurrent retry / restart / revocation / confirmation tests; no silent `BLITZ_SANDBOX_TESTS` skips in CI gate. |
| **Phase 1B** | Composable Presets, Discovery, Schema & SDK Parity (`next`) | Builder presets (`DirectOnly`, `Hybrid`, `CodeAct`); per-operation grant-filtered discovery across all paths + view-keyed cache; multi-tenant-safe handshake hints; budgeted multi-topic/search `help` (`preview`); validated synthetic examples (`blitz-manifest`); strict-mode-safe schema projection; `check_spec.py` covering all packaged specs + per-preset wire-size measurement; TS/Py/Go SDK exact-wire-name & cross-era round-trip fixes. | `python3 tools/check_spec.py`; TS/Py/Go cross-era round-trip tests; genuine `DirectOnly` arms added to `FS-01`/`GH-01`/`WEB-01` alongside unchanged CodeAct control arm, asserting exact tool inventory, disabled-call rejection, and identical backend effects. |
| **Phase 2** | Minimum Replay Gate, 2-Arm Decision Policy & Knowledge/Skills | Synthetic trajectory replay + independent effect monitor + dev/holdout split; versioned 2-arm `decision_rule_ab_v1` with vectors (missing usage, zero successes, budget exhaustion, smoke-diagnostic guard); initial `knowledge/` corpus with strict provenance/confidence frontmatter; repo-wide hygiene scanner (`check_knowledge.py`); `skills/` (`blitz-diagnose`, `blitz-design`, `blitz-eval`, `blitz-distill`) referencing only implemented tooling; updated `README.md` & `docs/INDEX.md`. | Replay/monitor unit tests; decision vectors passing; hygiene scan across all published artifacts; skill dry-runs on synthetic fixtures. |
| **Phase 3** | Observation Proxy & In-Situ A/B Flywheel | Bounded-enum server telemetry + `blitz-observe` stdio wrapper; local allowlisted transcript parsers (Codex/Claude/Antigravity) with synthetic secret-injection tests; session-enrolled in-situ A/B routing & reporting; synthetic case scaffolding workflow. | Secret-injection zero-leakage tests; parser fixture coverage tests; in-situ session-unit assignment & resume-dedup tests; powered A/B validation before promoting `next` changes to `main`. |

*(Any downstream application of these toolkit features or knowledge patterns to private repositories is tracked separately in those repositories and excluded from this public plan and repo.)*

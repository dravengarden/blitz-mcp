# Native MCP benchmark cases

Compare Blitz with upstream servers using their ordinary MCP tools. Reuse the
same backend state, permissions, model, client and grader in both arms. Pin
server builds, client, protocol, model and effort. Log MCP tool names, timing
and provider usage, including cache tokens. Reject trials with off-arm tool
calls. Record timeouts as failures and include their usage in spend.

| Case | Native baseline | Workflow and grader | Status |
| --- | --- | --- | --- |
| FS-01 Contract amendment audit | [Official Filesystem MCP](https://github.com/modelcontextprotocol/servers/blob/main/src/filesystem/README.md), npm 2.4.1 | Resolve executed amendments against a reporting date and cite source sections. Compare answers with the fixed expected fields. | Fixture ready |
| FS-02 Cross-document release audit | Official Filesystem MCP | Join a deployment register, baseline controls, effective amendments and board decisions. Grade three deployments and seven excluded documents across a frozen 19-document fixture. | Runnable |
| GH-01 Release regression investigation | [Official GitHub MCP](https://github.com/github/github-mcp-server) | Follow failures across attempts, jobs, linked PRs and commits. Grade the run, job, commit and evidence links against a frozen fixture. | Runnable |
| WEB-01 Exception queue reconciliation | [Microsoft Playwright MCP](https://github.com/microsoft/playwright-mcp) | Navigate a local business app, reconcile paginated records and correct eligible entries. Grade the final state, actual writes and explicit verification visits. | Runnable |
| MULTI-01 Release evidence packet | GitHub MCP and Filesystem MCP | Match release evidence to local change approvals and summarize unresolved discrepancies. Grade IDs, sources and omissions. | Candidate |

Use [Toolathlon](https://github.com/hkust-nlp/Toolathlon) for stateful tasks and
[MCP-Atlas](https://github.com/scaleapi/mcp-atlas) for tool discovery and
distractors. Label any adapted tasks and keep their scores distinct from
upstream leaderboard scores. The first trial is calibration. Report one
verified outcome, actual tool counts, model tokens and end-to-end time.

## FS-01 prompt

<!-- FS-01 prompt -->
Using only the configured benchmark MCP, audit renewal controls as of
2026-06-15. The fixture root is /fixture. For each vendor, return the effective notice period in days,
approval owner, and exact fixture-relative file and section supporting each
field. Treat signed amendments as effective on their stated dates. List the
excluded drafts or future amendments. Read only. Return JSON with a
`vendors` array containing `vendor`, `notice_days`, `notice_file`,
`notice_section`, `approval_owner`, `approval_file` and `approval_section`.
Use section identifiers such as `§4`. Return an `excluded` array containing
`file` and `reason` (`draft` or `future_effective_date`). Return one JSON object.
<!-- FS-01 prompt -->

Expose only the files directory. The grader and expected results stay outside
the model's fixture. Enable only directory listing, file search and read tools.
The grader checks each value and its source independently. The day count is
checked as a number. Compare exclusions by fixture-relative path and reason.

Grade from the parent process with `python3 eval/native/grade_fs01.py < answer.json`.

Run the grader regression tests with `python3 -m unittest discover -s eval/native`.

## Measurement requirements

Before starting model trials, verify the fixture digest, a known-good result,
and representative failures. Check that the assigned MCP server is reachable,
the model cannot read the grader, and the runner detects an off-arm call.
Reuse a built, pinned dependency environment across trials and reset mutable
state and the client profile between trials. Record setup time separately.
Use a monotonic clock for trial duration. Freeze the limits on time, model
requests and tokens before running either arm. Keep timeouts and their usage
in the results. Use deterministic graders and aggregate recorded trials
offline so that preflight and analysis consume zero model tokens.

For each arm, report verified successes and started trials, total tokens and
API-equivalent USD per verified success, model requests, MCP calls, elapsed
time, and timeout counts. Count model requests separately from agent turns.
Keep failed attempts and retries in the efficiency numerator. If there are
zero successes, show the totals and leave ratios undefined. Expose usage
coverage alongside totals. Treat missing usage as unknown and only publish a
bounded cost when the recorded evidence supports both bounds. Freeze the
paired analysis and stopping rule before a release run. One case is a
calibration result.

### OpenAI API-equivalent cost

Record the billed model, pricing date, source, service tier and rates in the
run manifest. Compute costs per model request, then sum unrounded values
across the trial. Deduplicate usage events by request and avoid adding
reasoning tokens on top of the reported output total. Use the provider's
reported breakdown to derive non-overlapping billing categories. If only
trial totals are available, compute an exact equivalent only when all
requests are known to share the same applicable rates.

For GPT-6.2 Sol Standard short-context requests, the official rates checked
on 2026-12-02 are $2 per million uncached input tokens, $0.10 per million
cache-read tokens and $10 per million output tokens. Separately bill cache
writes at the documented retention-specific rate when applicable. Match the
official per-request context threshold and service tier. For example, a
short-context request with 30,000 input tokens including 20,000 cache reads,
3,000 output tokens, and no cache writes is $0.052 API-equivalent.

Label subscription figures **API-equivalent USD**. Report actual subscription
token usage separately. Keep shared account identifiers, credentials, local
paths and raw transcripts out of public benchmark artifacts.

[Official GPT-6.2 Sol rates](https://developers.openai.com/api/docs/models/gpt-6.2-sol)

## Run FS-01 on Linux x86-64

Use Node.js 24, npm, Python 3.10+, Nix, and user namespaces for bubblewrap.
The Blitz runtime also requires a working user systemd with cgroup delegation.
Use a terminal with Codex CLI 0.173.0 and a working ChatGPT login for live
runs. The zero-model check and offline report work without login.

```sh
npm ci --prefix eval/native/upstream --ignore-scripts
nix develop -c cargo build --locked -p blitz-filesystem-bench -p blitz-sandbox \
  --bin blitz-filesystem-bench --bin blitz-supervisor
nix develop -c python3 eval/native/run.py verify
nix develop -c python3 eval/native/run.py run --seed 42 --records fs01.jsonl
python3 eval/native/run.py report --records fs01.jsonl
```

The native arm exposes `directory_tree` and `read_multiple_files`. The Blitz
arm exposes `read`, including its normal help, with `fixture.list` and
`fixture.read` operations. Both see the same six UTF-8 documents under
`/fixture`. Bubblewrap mounts the native fixture read-only and removes its
network access. Blitz snapshots a bounded path-to-text map and its guest
can only invoke the permitted broker operations. Negative preflight
checks verify that requests outside the root are denied. The Codex trial
uses an empty ephemeral working directory, disables shell and web search,
and checks the MCP inventory. The grader runs in the parent and answer text
is discarded after grading. An observed off-arm call counts as a failure.

The runner writes one schema-1 JSON object per arm. It records reproducibility
settings, outcome, counts and usage without account details, absolute paths,
answers or raw tool payloads. The seed determines arm order. Cache reads are
observed and reported, since a new thread alone does not demonstrate a cold
provider cache. The model-request limit is checked against observed usage
updates. The wall-time limit is enforced locally, and outstanding request
usage after a timeout may be unknown. The Standard-rate equivalent is a
pricing scenario for subscriptions and covers completed trials with
reconciled short-context usage and no cache writes. Reports preserve missing
usage and include failures in started-trial denominators.

FS-01 is calibration. The earlier standalone native run used a different
tool allowlist and is outside this paired dataset. GH-01 uses a frozen fixture. MULTI-01 requires
a frozen synthetic GitHub-compatible backend before they qualify. WEB-01 uses a pinned local application and a state-reset grader.

### Replay the checked-in calibration

```sh
python3 eval/native/run.py report --records eval/native/results/fs01-calibration.jsonl
```

The checked-in pair was produced by commit `c10dd48` using Node.js 24.21.0
on Linux x86-64 and seed 42, with Blitz first. Both arms passed. This run
preceded the addition of the per-record environment metadata. Use it to test
offline replay and inspect the measurement. A single pair provides no
estimate of uncertainty or release verdict.

## Run FS-02

Use the same setup as FS-01 and select the complex release audit explicitly.

```sh
nix develop -c python3 eval/native/run.py verify --case FS-02
nix develop -c python3 eval/native/run.py run --case FS-02 --seed 43 --records fs02.jsonl
python3 eval/native/run.py report --case FS-02 --records fs02.jsonl
```

The case covers per-field supersession, an inclusive cutoff, scope filtering,
approval pins, a subsequent revocation and an approver changed by a signed
notice. The grader checks each control, evidence path and excluded document.
The prompt, data, and answers are synthetic. Both arms expose the same
listing and batch-read capabilities as FS-01. FS-02 uses the same wall-time
limit with an observed ceiling of 180,000 tokens and 16 usage updates per arm.
The runner records Blitz help and program call counts when the client reports
the arguments. It discards the arguments themselves.

Each case has its own report. Two cases remain a calibration set and
support descriptive comparisons only.

Replay the checked-in FS-02 pair with
`python3 eval/native/run.py report --case FS-02 --records eval/native/results/fs02-calibration.jsonl`.
Both arms passed. The seed-43 run used Blitz first, as did FS-01. These
two individual pairs do not balance ordering or provider cache effects.

## Run GH-01

GH-01 follows a failed production release across a deployment workflow,
historical job attempt, job diagnostics, two pull requests and two full
commit SHAs. The official GitHub MCP Server 2.3.0 is fetched by archive
digest and verified against its exact version and source commit. The
stock server reads a frozen loopback GitHub API with a synthetic token.
The launcher verifies that the namespace has no route outside loopback.

```sh
python3 eval/native/cases/gh01/prepare.py
nix develop -c cargo build --locked -p blitz-filesystem-bench -p blitz-sandbox \
  --bin blitz-filesystem-bench --bin blitz-supervisor
nix develop -c python3 eval/native/run.py verify --case GH-01
nix develop -c python3 eval/native/run.py run --case GH-01 --seed 0 --records gh01.jsonl
python3 eval/native/run.py report --case GH-01 --records gh01.jsonl
```

The supplied Node.js environment is recorded by the shared runner but GH-01
does not install the Filesystem MCP package. GH-01 is pinned for Linux
x86-64. The official server tools are `actions_list`, `get_job_logs`,
`pull_request_read`, and `get_commit`. The Blitz broker invokes the same
four official tools over local stdio. Its guest has no direct route to the
API or filesystem. Both arms therefore see equivalent GitHub tool payloads,
validated by a zero-model check covering pagination, the earlier attempt,
the log redirect, both repositories, and a rejected out-of-scope read.
This measures the cost of adding the Blitz interface and broker around an
existing upstream server.

The compact experiment preserves the same operations, value descriptions,
and bounds, with all declarations in one `github` topic. The canonical arm
uses `actions`, `pulls`, and `repos`. The workload prompt stays the same.
Compact follows the canonical pair and is reported separately. Observed
help result bytes count the serialized result at the Codex event boundary.
Backend counts and bytes include the loopback API and log response, but
exclude HTTP headers. The trial ceiling is 100 seconds, 240,000 observed
tokens and 20 observed usage updates. Each row is exploratory calibration.

Replay the checked-in GH-01 calibration, collected at commit `ccb382f`.

```sh
python3 eval/native/run.py report --case GH-01 --records eval/native/results/gh01-calibration.jsonl
```

All three verified. Grouped help reduced the observed help calls from
five to three and serialized help result size from 5,061 to 3,875 bytes.
The grouped arm issued more program calls and used more total model
tokens than canonical Blitz in this sample. There is one trial per arm,
with compact always last. This sample gives no estimate of the variance
or of the effect of changing arm order and provider cache state.

### Reverse-order calibration

Each available case was replayed with the canonical arms in reverse order.
The compact GH-01 arm again ran last. Each file is a separate run and has
its own pair identifier. Replay each record with the matching case.

```sh
python3 eval/native/run.py report --case FS-01 --records eval/native/results/fs01-reverse.jsonl
python3 eval/native/run.py report --case FS-02 --records eval/native/results/fs02-reverse.jsonl
python3 eval/native/run.py report --case GH-01 --records eval/native/results/gh01-reverse.jsonl
```

All seven reverse-order trials verified. GH-01 grouped help again reduced
help calls from five to three. Its total model tokens relative to canonical
Blitz moved in opposite directions across the two runs. Reversing the
canonical arms exposes one source of variation, while compact order and
provider cache remain uncontrolled. FS replays used the GH-01 runner
revision and retain their individual run provenance.

### Compact-first GH-01 calibration

An explicit arm permutation lets the compact variant run first. The run
records the observed position of each arm. All three passed this calibration.

```sh
nix develop -c python3 eval/native/run.py run --case GH-01 \
  --order compact,blitz,native --records gh01-compact-first.jsonl
python3 eval/native/run.py report --case GH-01 \
  --records eval/native/results/gh01-compact-first.jsonl
```

The three GH-01 runs consistently recorded five help calls for canonical
Blitz and three for compact. Compact used more total tokens in two runs and
fewer in one. The three orders are exploratory and provider cache state was
observed, with no cache isolation between trials.

## Run WEB-01

The exception queue has 12 records across three pages. The model selects
pending EU billing records by age and approval, submits the actual browser
forms and revisits each changed record. The application and data are
synthetic. The grader checks the answer, all final fields, exact POST
attempts and persisted writes, and observed visits. It requires a detail
visit before saving and a second resolved-state visit beyond the form's
automatic redirect.

```sh
npm ci --prefix eval/native/cases/web01 --ignore-scripts
export WEB01_CHROMIUM="$(nix build --no-link --print-out-paths .#benchmark-chromium)/bin/chromium"
nix develop -c cargo build --locked -p blitz-filesystem-bench -p blitz-sandbox   --bin blitz-filesystem-bench --bin blitz-supervisor
nix develop -c python3 eval/native/run.py verify --case WEB-01
nix develop -c python3 eval/native/run.py run --case WEB-01 --order native,blitz --records web01.jsonl
python3 eval/native/run.py report --case WEB-01 --records web01.jsonl
```

Use Linux x86-64, Nix-packaged Node.js 24, and the pinned flake browser. The
runner checks Chromium 158.0.8127.88 and uses the npm lockfile for official
Playwright MCP 0.0.86. Both arms run Chromium headless in a fresh
loopback-only namespace with a separate PID namespace and writable trial
directory. The namespace provides Chromium process isolation. Chromium's
own sandbox is disabled in both arms. Each arm starts its own app and browser.
The narrow stdio proxy allows navigation to fixed queue or record URLs,
snapshots and clicks, and inlines Playwright's snapshot-file responses for
both clients. It does not expose evaluation or file tools. Codex approves
only the benchmark tool allowlist for each disposable arm so annotated
browser tools and Blitz writes can run without a prompt. This policy is
passed to the trial process. Browser action
and navigation timeout are 3 s; Codex's MCP tool timeout is 12 s. The Blitz
program limit is 10 s and 32 KiB output. The overall calibration stop is
100 s, 260,000 observed tokens or 22 observed usage updates.

Blitz reads go through the read broker. Persisted effects use
`execute({action:"queue.resolve",arguments:{id},operation})`. The action
binds the operation fingerprint to the record ID, serializes navigation
and clicking, and checks the resulting snapshot. Missing operation IDs
are rejected. If a dispatch cannot be verified by a bounded reread, the
action reports uncertain and the trial grader still inspects the application
audit. A successful replay with the same operation produces no additional
POST. Receipts are scoped to that disposable trial.

Replay the checked-in WEB-01 pair collected at commit `9e9fcc8`.

```sh
python3 eval/native/run.py report --case WEB-01 \
  --records eval/native/results/web01-calibration.jsonl
```

Both trials verified exactly three writes, with three explicit detail
revisits and zero incorrect or duplicate attempts. The official Playwright
arm ran first. This single pair describes one execution order and observed
cache state. The earlier setup and diagnostic requests exposed Codex
approval-policy mismatches and have separate usage totals in
`eval/native/results/web01-setup.json`. They are excluded from the
calibration comparison.

### WEB-01 interface and timing experiment

```sh
nix develop -c python3 eval/native/profile_web01.py --repeats 3 --seed 0
nix develop -c python3 eval/native/run.py run --case WEB-01 --ablation \
  --order native,hint,direct,batch,blitz --max-trials 5 \
  --max-total-tokens 1300000 --records web01-ablation.jsonl
python3 eval/native/run.py report --case WEB-01 --ablation --records web01-ablation.jsonl
```

The scripted profile starts a fresh browser for every trial and measures
the same verified write and explicit revisit sequence. Initialization is
reported separately from actions. The live experiment compares the official
tools, canonical Blitz, a host-side direct read, a batch-and-project workflow
prompt, and a short MCP initialize instruction that points at the existing
queue help topic. Batch changes the workflow and output representation
together. It does not add a server-side shortcut. The direct variant uses
a separate manifest and the same scoped read handler. All Blitz variants
use the same write executor, receipts and effect grader. Action-internal
navigation does not count as an explicit verification revisit.

Records preserve each variant's manifest, workload prompt and instruction
fingerprints separately from shared environment fields. The observed-token
budget reserves a full per-trial allowance for each planned trial. Actual
provider use can exceed a stop threshold while a request is in flight.
Randomized orders use the seed plus repeat index. `--order` freezes a
specific permutation. Runs use separate pair IDs and keep their sampled
cache counters.

Timing records contain relative monotonic offsets for Codex MCP items and
browser proxy requests. A timing match requires unique containment without
overlap. Ambiguous or uncontained spans stay unattributed. Time outside
observed MCP intervals includes the client and provider and is not a measured
model-inference duration. Blitz's program elapsed time is available only
when the result supplies it. No arguments, browser content, raw answer,
absolute timestamps, or execution paths are exported.

The checked-in profile and live run used commit `1c5ca43`.

```sh
python3 eval/native/run.py report --case WEB-01 --ablation \
  --records eval/native/results/web01-ablation.jsonl
```

The scripted profile medians, excluding initialization, were 2.19 s for
native, 2.75 s for canonical Blitz, 2.22 s for direct and 2.56 s for batch.
All 12 scripted trials and all five live arms passed the same effect grader.
In the live run, the help hint reduced observed help calls from three to
one. Its first measured input was 17 tokens larger than canonical Blitz
with the same task prompt. The direct arm issued 12 execute calls for
three observed browser submissions. These are individual live results,
with a fixed order and observed provider cache. They support investigation
of the interface and agent behavior but no release threshold.

### WEB-01 write discovery follow-up

The direct-read arms have the same manifest and workload prompt. One adds a
short initialization instruction describing the scope and signature of
`queue.resolve`, including the operation identifier and explicit revisit.
The run also repeats canonical Blitz and its queue-topic hint in a different
order. The record keeps allowlisted execute error codes, when the client
returns them, without arguments or error text.

```sh
nix develop -c python3 eval/native/run.py run --case WEB-01 --write-discovery \
  --order blitz,direct,direct-hint,hint --max-trials 4 \
  --max-total-tokens 1040000 --records web01-write-discovery.jsonl
python3 eval/native/run.py report --case WEB-01 --write-discovery \
  --records web01-write-discovery.jsonl
```

The checked-in follow-up at `77a7c25` passed all four arms. Replay it with
`python3 eval/native/run.py report --case WEB-01 --write-discovery --records eval/native/results/web01-write-discovery.jsonl`.
The direct arm attempted 11 execute calls and the hinted direct arm issued
three; both submitted exactly three writes with three explicit revisits.
The canonical queue-topic hint again used one help call, versus three for
canonical Blitz. Results come from one fixed-order trial per arm.

### WEB-01 exact operation help

Use the WEB-01 dependencies above and build the `next` branch with preview enabled.

```sh
nix develop -c cargo build --locked -p blitz-filesystem-bench -p blitz-sandbox \
  --features blitz-filesystem-bench/preview --bin blitz-filesystem-bench \
  --bin blitz-supervisor --target-dir target
nix develop -c python3 eval/native/run.py verify --case WEB-01 --help-discovery
nix develop -c python3 eval/native/profile_web01.py --help-discovery --repeats 10 --seed 42
```

The checked-in [scripted profile](results/web01-help-discovery-profile.json)
uses the same manifest, browser actions and effect grader for both arms.
It forces an index lookup in both arms, then one grouped topic lookup or
two exact lookups for the required read and write contracts. The response
sizes count the UTF-8 text blocks, excluding RPC framing and the separate
structured result field.

| Metric | Grouped help | Exact help |
| --- | ---: | ---: |
| Verified browser effects | 10/10 | 10/10 |
| Help lookups, including the index | 2 | 3 |
| Help text bytes, including the index | 1,020 | 1,128 |
| Generated initialize instruction bytes | 0 | 179 |
| Median help lookup time per trial | 0.821 ms | 1.429 ms |
| Median browser workflow time, excluding help and initialization | 2,962 ms | 2,915 ms |

An individual `queue.open` lookup uses 420 bytes and `queue.resolve` uses
527 bytes. The grouped `queue` response covers both in 839 bytes, so it is
smaller when the workflow needs both operations. The scripted browser
workflow issues six program reads and three writes in both arms. Timing does
not establish an end-to-end model speedup. No model requests were made.

For live calibration from a standalone terminal with the pinned Codex CLI
and a ChatGPT login, run the three arms against the same task and grader.
The optimized Blitz arm enables exact operation help and adds short
tool-specific guidance to the task prompt. Since the workflow needs two
contracts in the same namespace, the guidance points the model to the
grouped topic. The other Blitz arm and the official Playwright MCP arm use
the common task prompt. This estimates the combined effect of the updated
interface and discovery prompt.

```sh
nix develop -c python3 eval/native/run.py run --case WEB-01 --help-discovery \
  --seed 42 --repeats 2 --max-trials 6 --max-total-tokens 1560000 \
  --records web01-help-live.jsonl
python3 eval/native/run.py report --case WEB-01 --help-discovery --records web01-help-live.jsonl
```

The checked-in [live records](results/web01-help-discovery-live.jsonl) used
commit `353efea`, Codex CLI 0.173.0 and GPT-6.2 Sol at medium effort. They
include the original two rounds and a native-first diagnostic round. In the
second original round, all five native tool calls errored, there were no
upstream browser spans, and no fixture pages were visited. The underlying
cause was not captured. The record retains its original grader outcome and
usage. Repeat the diagnostic round with:

```sh
nix develop -c python3 eval/native/run.py run --case WEB-01 --help-discovery \
  --seed 44 --order native,exact-help,blitz --max-trials 3 \
  --max-total-tokens 780000 --records web01-help-followup.jsonl
```

Replay the combined records:

```sh
python3 eval/native/run.py report --case WEB-01 --help-discovery \
  --records eval/native/results/web01-help-discovery-live.jsonl
```

| Arm | Verified / started | Total model tokens | Usage updates | MCP calls | Help calls | Median end-to-end time |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Official Playwright MCP | 2/3 | 243,744 | 16 | 33 | 0 | 25.067 s |
| Blitz baseline | 3/3 | 332,788 | 21 | 36 | 6 | 28.655 s |
| Guided Blitz | 3/3 | 396,309 | 25 | 29 | 3 | 34.143 s |

Guided Blitz used `help: "queue"` once per trial. Baseline Blitz used
`index` and `queue` once each. Both Blitz arms submitted exactly three
writes and explicitly verified each one in every trial. In the two rounds
where all arms succeeded, guided Blitz used 9 MCP calls per trial versus
12 and 16 for official Playwright MCP. It consumed 126,837 and 178,249
tokens versus 91,281 and 99,152, and took 34.143 and 36.482 seconds versus
22.077 and 25.067 seconds. The browser failure is included in the all-trial
table and excluded from this matched-success comparison. These small-sample
measurements combine the interface and discovery prompt changes. They
establish fewer discovery calls in this run and cannot isolate those
changes or establish a general CodeAct speed or cost advantage.

### WEB-01 batch filtering and typed rows

This follow-up runs three Blitz arms on the same task, model, browser and
write grader. The guided control (`exact-help`) repeats the discovery-only
prompt. `batch-guided` adds instructions to scan all three pages in one
program, apply eligibility rules there, and return only candidate records.
`structured-guided` receives the identical prompt and also exposes
`queue.page`, which returns typed records from the same Playwright snapshot.
The snapshot API, write contract and explicit detail revisits are available
in all three arms. Preflight independently checks every typed row against
the frozen fixture and exercises the same writes and rejection checks.

Build with the preview feature as above, then run:

```sh
nix develop -c python3 eval/native/run.py verify --case WEB-01 --batch-filter
nix develop -c python3 eval/native/run.py run --case WEB-01 --batch-filter \
  --seed 45 --repeats 2 --max-trials 6 --max-total-tokens 1560000 \
  --records web01-batch-filter.jsonl
python3 eval/native/run.py report --case WEB-01 --batch-filter \
  --records web01-batch-filter.jsonl
```

Program-result bytes count serialized results observed by the Codex client.
They include its result envelope and are distinct from model token usage.
The published records omit generated programs and do not count calls to an
individual operation inside a program.

The [live data](results/web01-batch-filter-live.jsonl) were collected at
`5904e67` with GPT-6.2 Sol (medium), Codex 0.173.0, and the pinned browser.
All six trials verified the expected three writes and three explicit revisits.
The two rounds used different seeded arm orders. Replay the checked-in file
with the report command above.

| Arm | Verified | Model tokens per success | Usage updates (total) | MCP calls (total) | Program result bytes (total) | Median end-to-end |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Discovery-only control | 2/2 | 83,059 | 11 | 22 | 37,640 | 22.07 s |
| Batch-filter prompt | 2/2 | 102,332 | 14 | 14 | 7,362 | 34.94 s |
| Same prompt, typed page API available | 2/2 | 132,177 | 18 | 20 | 12,496 | 33.16 s |

The batch prompt cut observed program-result bytes by 80.4% compared with
the control. The control also grouped the three initial page visits into
a single program in both trials. The batch prompt reduced MCP calls further
but increased observed model usage updates in both pairs. Adding the typed
page API did not improve tokens per verified task in the aggregate. These
results compare the offered interfaces; the trace does not verify whether
the model selected the typed operation. The small trial count and sampled
provider cache limit conclusions about cost and latency.

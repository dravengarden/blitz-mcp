# Native MCP benchmark cases

Compare Blitz with upstream servers using their ordinary MCP tools. Reuse the
same backend state, permissions, model, client and grader in both arms. Pin
server builds, client, protocol, model and effort. Log MCP tool names, timing
and provider usage, including cache tokens. Reject trials with off-arm tool
calls. Record timeouts as failures and include their usage in spend.

| Case | Native baseline | Workflow and grader | Status |
| --- | --- | --- | --- |
| FS-01 Contract amendment audit | [Official Filesystem MCP](https://github.com/modelcontextprotocol/servers/blob/main/src/filesystem/README.md), npm 2.4.1 | Resolve executed amendments against a reporting date and cite source sections. Compare answers with the fixed expected fields. | Fixture ready |
| FS-02 Cross-document terms audit | Official Filesystem MCP | Trace revised references across document versions and verify each quoted reference and source. Start from [Toolathlon detect-revised-terms](https://github.com/hkust-nlp/Toolathlon/tree/main/tasks/finalpool/detect-revised-terms). | Candidate |
| GH-01 Release regression investigation | [Official GitHub MCP](https://github.com/github/github-mcp-server) | Follow failures across attempts, jobs, linked PRs and commits. Grade the run, job, commit and evidence links against a frozen fixture. | Candidate |
| WEB-01 Exception queue reconciliation | [Microsoft Playwright MCP](https://github.com/microsoft/playwright-mcp) | Navigate a local business app, reconcile paginated records and correct eligible entries. Grade the resulting database state and check for extra writes. | Candidate |
| MULTI-01 Release evidence packet | GitHub MCP and Filesystem MCP | Match release evidence to local change approvals and summarize unresolved discrepancies. Grade IDs, sources and omissions. | Candidate |

Use [Toolathlon](https://github.com/hkust-nlp/Toolathlon) for stateful tasks and
[MCP-Atlas](https://github.com/scaleapi/mcp-atlas) for tool discovery and
distractors. Label any adapted tasks and keep their scores distinct from
upstream leaderboard scores. The first trial is calibration. Report one
verified outcome, actual tool counts, model tokens and end-to-end time.

## FS-01 prompt

Using only the configured Filesystem MCP, audit renewal controls as of
2026-06-15. For each vendor, return the effective notice period in days,
approval owner, and exact fixture-relative file and section supporting each
field. Treat signed amendments as effective on their stated dates. List the
excluded drafts or future amendments. Read only. Return JSON with a
`vendors` array containing `vendor`, `notice_days`, `notice_file`,
`notice_section`, `approval_owner`, `approval_file` and `approval_section`.
Use section identifiers such as `§4`. Return an `excluded` array containing
`file` and `reason` (`draft` or `future_effective_date`).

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

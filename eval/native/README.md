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
field. Treat signed amendments as effective on their stated dates. List the excluded drafts or future amendments. Read only. Return JSON with a
`vendors` array containing `vendor`, `notice_days`, `notice_file`,
`notice_section`, `approval_owner`, `approval_file` and `approval_section`.
Use section identifiers such as `§4`. Return an `excluded` array containing
`file` and `reason` (`draft` or `future_effective_date`).

Expose only the files directory. The grader and expected results stay outside
the model's fixture. Enable only directory listing, file search and read tools.
The grader checks each value and its source independently. The day count is
checked as a number. Compare exclusions by fixture-relative path and reason.

Grade from the parent process with `python3 eval/native/grade_fs01.py < answer.json`.

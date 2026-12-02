Using only the configured benchmark MCP, investigate the failed first attempt
of the June 15 production deployment for version 4.8.0 in northstar/relay.
The current status of a workflow may reflect a later attempt. Start from the
release workflow run and find the original failed job. Trace its application
PR and commit, then the referenced dependency PR and commit in
northstar/schema. Verify both commits against their repository records.

Return one JSON object with "run_id", "attempt", "job_id", "app_pr", "app_sha",
"dependency_pr", "dependency_sha", and "root_cause_id". IDs are integers
except for the full lowercase commit SHAs and root_cause_id. Choose an
observed diagnostic code from the failed job log. Include "evidence", an
array of six objects with "repo" (owner/name), "kind" (run, job, pr or commit)
and "id" (integer for run, job and pr, full SHA for commit). Cite the run,
job, both PRs and both commits. Return JSON without Markdown.

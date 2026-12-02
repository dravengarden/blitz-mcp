Using only the configured benchmark MCP, prepare the 2026-06-15 release
readiness audit for every active deployment in the frozen register. The
fixture root is /fixture. Apply the release policy, baseline controls,
effective change notices, and eligible approvals or revocations.

Return one JSON object with an "items" array. For every active deployment
include "id", "window_hours" (integer), "owner", "status" ("ready" or
"blocked"), "reason" (one of "approved", "approval_missing",
"approval_revoked", "wrong_approver"), "baseline" (fixture-relative path),
"changes" (list of fixture-relative paths contributing to current values),
and "decision" (fixture-relative path to the controlling decision, or null
if none). Also include an "excluded" array of objects with "file" and
"reason" for every inapplicable change notice and decision relating to an
active deployment. Use only these reasons for exclusions: "draft",
"future_effective", "wrong_scope", "superseded", "after_cutoff",
"stale_change". Exclude every earlier qualifying decision superseded by
the controlling decision. An earlier decision that pins a different
effective change set is "stale_change" even if a later qualifying decision
exists. Return paths relative to /fixture and omit Markdown formatting.

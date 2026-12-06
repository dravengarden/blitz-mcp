---
name: ops-review
description: Inspect synthetic staging snapshots and prepare a reviewed operations report.
license: Apache-2.0
---
# Operations review

- Call `snapshot_status` before proposing a change.
- `export_report` may return a compact summary and a resource link. Read the
  link over MCP only when the full row set is necessary.
- `purge_snapshot` requires Form Mode confirmation of the exact snapshot ID.
  A declined or cancelled confirmation must leave the snapshot unchanged.
- `start_report` returns a task. Poll it, supply the requested report scope,
  and obtain the final tool result. Cancellation is cooperative.

Read [the reporting guide](references/reporting.md) for scope definitions.

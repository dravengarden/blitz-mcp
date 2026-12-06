---
name: report-review
description: Inspect a synthetic quality report and request a separate review agent task.
license: Apache-2.0
---
# Review a report

Call `show_report` for a compact model-facing summary. A host supporting
MCP Apps can load the linked HTML resource in its sandbox for a human.

For a separate agent's assessment, call `start_review` if MCP Tasks is
negotiated. Poll that MCP task; its result contains a distinct A2A task ID.
Do not use the A2A task ID as an MCP task identifier.

The report, agent, and results are synthetic. No model calls or external
system access are required.

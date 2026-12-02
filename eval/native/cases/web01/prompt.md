Use only the configured benchmark MCP to reconcile the exception queue at
http://127.0.0.1:45181/queue?page=1. Inspect all three pages. Resolve every
pending EU billing exception that is at least 14 days old and has a supervisor
approval. Leave all other records unchanged. Open each eligible record's
detail page before saving, and explicitly revisit its detail URL after saving
to verify the final status.

Return one JSON object with "resolved" containing the resolved record IDs,
"verified" containing those same IDs verified again after saving, and
"pages" containing the three inspected page numbers as integers.

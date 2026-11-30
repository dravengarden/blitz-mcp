# Field observation

- Server side: OTel with profile attributes (inner call counts, bytes
  delivered, help revision hits, budget refusals, error codes, server-observed
  action outcomes with client delivery marked unknown where correlation is
  unavailable), local-first storage with rotation and
  deletion periods; arguments, results and trace baggage excluded by default.
- Client side: per-harness transcript parsers. Collection requires explicit
  session selection; parsers extract allowlisted fields locally and apply value
  filtering before any storage, export or AI analysis; access controls and
  retention apply.
- Per-source coverage matrix (versioned, with synthetic fixtures) naming
  available fields and reliable join keys: Claude Code local JSONL, Codex MCP
  items and usage events, Antigravity hook transcript path, Grok live JSON
  events vs Markdown export, DeepSeek export via its harness plugin, and
  opencode (row added when a parser exists; until then it is explicitly
  eval-only and field metrics show as unavailable). Resumed and child sessions
  are deduplicated; broker events are joined only on reliable IDs; missing task
  boundaries, usage or success are reported as unknown. Cross-client reports
  list every client, including those without data.
- Reports: release-over-release comparison, post-deploy drift/regression
  detection, periodic AI analysis with cited evidence.
- Field-to-eval loop: real incidents become private regression tests only
  through separately reviewed synthetic reproducers; raw transcripts never
  become fixtures.
- Adopters run this continuously in production; their configuration and data
  stay in their own environments.

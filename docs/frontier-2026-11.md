# Frontier baseline (verified 2026-11-30)

Snapshot of the protocol, SDK, client and sandbox landscape that shaped the
v1 design. Re-verify before relying on any item.


- Spec `2026-07-28`: stateless core (no `initialize`, no session id),
  `server/discover`, MRTR (`resultType:"input_required"`, the client reissues the
  original method with returned state), Tasks as extension
  `io.modelcontextprotocol/tasks` (`tasks/get` recovery, optional notifications),
  `subscriptions/listen`, `extensions` capability, `ttlMs`/`cacheScope` on
  designated discovery/list/resource-read results, deterministic `tools/list`
  ordering, JSON Schema 2020-12, `_meta` trace context (SEP-414). Draft: two
  minor changes. Next release 2027-03-30 (SDK beta 2027-02-13).
- Final extension SEPs: Server Cards (2127), Skills (2640), Events (3415),
  Extensions + lifecycle (2133/3392). Experimental: tool annotations,
  interceptors, variants, file uploads, filesystems.
- SDKs: TS v2.4.0, Python v2.3.0 (marks Tasks lifecycle/negotiation as expected
  conformance failures), Go v1.8.0 / v1.9.0-pre.1, Rust rmcp 3.12.0.
  Conformance 0.2.0-alpha.12.
- Client side: Claude tool search and programmatic tool calling stable; Claude
  Code per-tool `_meta["anthropic/maxResultSizeChars"]`; OpenAI tool search and
  programmatic tool calling; Codex code mode injects MCP `outputSchema` into
  program types.
- OTel MCP semantic conventions: Development status, moved to
  `semantic-conventions-genai`; pin a version.
- Sandbox facts: Deno runtime in a one-year wind-down; `mcp-run-python`
  archived (Pyodide escapes, unbounded memory); isolated-vm in maintenance with
  bypassable memory limits; Bun `node:vm` is no security boundary. Standalone
  workerd defaults global `fetch` to its internet service unless configured
  otherwise.

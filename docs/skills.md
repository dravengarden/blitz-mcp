# Skills and multi-harness integration

Agent Skills (`SKILL.md`) installed locally are the primary, tested path:

- `blitz-integrate`: analyze a user repository and produce an integration
  plan naming which interfaces to adopt and in what order.
- `blitz-design`, `blitz-evals`, `blitz-observe`, `blitz-upgrade`.

Harnesses: Claude Code and Codex load skills natively; Antigravity, Grok Build
and the DeepSeek harness get per-harness install instructions plus an
`AGENTS.md` entry point. Remote skills over MCP (SEP-2640: resources
capability, `skills/list`/`skills/get`, manifest digest verification, host
approval) are offered additionally and claimed per client only after a
demonstrated load. Server Cards publish only allowlisted metadata; capabilities
are verified through live discovery. Extension stage, SDK pin and demonstrated
client support are tracked separately. Skill quality is measured per harness by
the eval suite.

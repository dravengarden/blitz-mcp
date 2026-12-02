# AGENTS.md

Guidance for coding agents working in this repository.

- Blitz MCP provides a complete, token-frugal MCP toolkit covering:
  - Read-only CodeAct (`read` + revisioned `help`)
  - Single-action idempotent writes (`execute({ action, arguments, operation })`)
  - Composed atomic staged-write transactions (`execute({ program, operation })` with taint-on-refusal)
  - Read-only operation receipt resolution (`receipt({ operation, domain? })`)
  - Manifest-declared direct shortcut tools, SDK resources, concurrent pooled sandboxes (`RuntimePool`), and dual-era MCP (`2026-07-28` + legacy)
- Keep the repository free of private infrastructure details, credentials,
  real transcripts and non-synthetic datasets.
- Pin dependencies exactly. Preview features belong behind the `next` channel
  and an explicit `preview` flag.
- Code, comments, docs and commit messages are in English.

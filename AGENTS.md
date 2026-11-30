# AGENTS.md

Guidance for coding agents working in this repository.

- Current phase: P0 (specification, schemas, vectors, spike preregistration).
  Read `docs/profile/v1.md`, `docs/adr/` and `docs/roadmap.md` first.
- v1 is read-path only. Do not add write-safety, idempotency or exactly-once
  claims outside `docs/writes/`.
- Keep the repository free of private infrastructure details, credentials,
  real transcripts and non-synthetic datasets.
- Pin dependencies exactly. Preview features belong behind the `next` channel
  and an explicit `preview` flag.
- Code, comments, docs and commit messages are in English.

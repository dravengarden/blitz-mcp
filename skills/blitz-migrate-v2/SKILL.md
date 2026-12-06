---
name: blitz-migrate-v2
description: Plan or perform an authorized migration from archived Blitz v0.1 CodeAct/legacy MCP to the stateless 2026-07-28 official-SDK composition, preserving business policy and isolating preview.
license: Apache-2.0
---

# Migrate to Blitz MCP v2

Use when moving an existing Blitz v0.1 integration or older MCP service.
The v0.1 CodeAct system is archived on the public repository's
`release/v0.1` branch (tag `v0.1.1`). v2 is a breaking architecture
change, not a compatibility adapter. Do not replace existing v0.1 pins
or imply its sandbox/transaction guarantees transfer automatically.

## Procedure

1. Inventory versions, transport, allowed operations, read/write
   behavior, authorization, idempotency/recovery requirements, stored
   state, client/harness support and tests. Preserve the old service
   pin and rollback plan; decide the new boundary before editing.
2. Select the official pinned SDK in the target language. Keep ordinary
   application tool names and schemas; use `server/discover` and send
   version/capabilities per request. Remove legacy handshake/session
   assumptions and old HTTP+SSE lifecycle from the v2 service. Do not
   implement a hidden fallback for unsupported peers.
3. Map historical wrappers to verified Skills, bounded resources and
   typed tools as appropriate. Read [the migration map](references/migration-map.md)
   for the specific boundary changes. There is no v2 mandatory
   status/read/execute/receipt or custom manifest surface.
4. Carry forward application authorization and effect guarantees
   explicitly. Add verified grant, tool/skill lockfile and strict schema
   policies. Where human input is required, use MRTR; for long-running
   work, persist Tasks. Neither MRTR nor Tasks replaces an application's
   transaction, idempotency or ambiguous-reply reconciliation policy.
5. Move connection state to explicit immutable snapshots, scoped caches,
   continuation state, TTL resource store or durable application/task
   store. Configure freshness, stream filters and bounded telemetry.
   Use Apps for separately rendered UI, not model-inlined HTML.
6. Migrate one authorized workflow against synthetic fixtures, then
   check all supported routes and denied cases. Compare outputs and
   effects with the reviewed business contract, not old wire shapes.
   Use the stable module imports; if evaluating 2027-03-30, use the
   separate entrypoint/feature and explicit preview flag and test
   stable behavior with preview disabled.
7. Document release/SDK pins, schema and data migration, unsupported
   clients, recovery/rollback and test evidence. If the old runtime is
   still required, keep that consumer on the separately pinned archive
   rather than making v2 pretend to be it. Do not publish, deploy,
   obtain credentials or approve irreversible operations.

## Local verification

Use the authorized local checkout and the language-specific README
(see `docs/guides/quickstart.md` and
`docs/guides/surface-and-migration.md`). From its root:

```sh
nix develop --no-update-lock-file -c python3 tools/check_knowledge.py
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 eval/replay/runner.py --split dev
nix develop --no-update-lock-file -c python3 tools/run_interop_matrix.py
```

Use the matching example smoke and native SDK checks; note actual
coverage and any unrun commands. Never run an old native v0.1
experiment or a paid model as a v2 verification step. Without a
local runner, deliver a migration plan with explicit evidence gaps;
only load remote skill references from the verified manifest.

## Output

Return an old-to-new mapping, smallest migration sequence, explicit
application preservation/recovery policy, changed files if authorized,
tests/results and rollback conditions. Mark any unsupported peer or
unverified authority as unresolved rather than attempting a protocol
downgrade or unsafe retry.

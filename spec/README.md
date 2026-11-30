# spec

Machine-readable artifacts for the lean CodeAct read profile v1. **Draft**:
nothing here is stable until the profile is accepted. Check everything with
`python3 tools/check_spec.py` (standard library only; also run in CI).

| Path | Contents |
|---|---|
| `manifest.schema.json` | Canonical operation manifest (JSON Schema 2020-12) |
| `tools/status.json`, `tools/read.json`, `tools/execute.json` | Resident tool definitions; their compact serialization must stay under 4096 bytes |
| `digest/v1.md`, `digest/digest-input.schema.json` | Digest, raw-ingress and per-field numeric grammar rules |
| `eras.json` | Protocol-era capability table (`2025-11-25`, `2026-07-28`) |
| `errors.json` | Error catalog and mapping rules |
| `vectors/encoding/v1.json` | Raw input → accept/reject → digest; digests come from `tools/blitz_ref.py` |
| `vectors/callbacks/v1.json` | Native JS values passed to broker bindings |
| `vectors/frames/v1.json` | Frame protocol behavioral cases |
| `vectors/scope/v1.json` | Read-scope leakage cases for adapters |
| `vectors/decision/v1.json` | P0 decision-rule cases for `tools/decision_rule.py` |

`tools/blitz_ref.py` is the executable reading of `digest/v1.md`; every host
implementation must agree with it on all encoding vectors. `crates/blitz-core` runs the encoding vectors against its own ingress and has an
executable runner for every frame vector. `crates/blitz-sandbox` runs every callback vector end to end in the sandbox.
Scope vectors are behavioral; runners arrive with the adapters in P1.

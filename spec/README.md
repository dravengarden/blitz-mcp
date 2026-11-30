# spec

Machine-readable artifacts for the lean CodeAct read profile. Planned for P0:

- `manifest.schema.json`: canonical operation manifest
- `tools/`: input/output schemas of `status`, `read` and `execute`
- `digest/`: versioned digest-input schema and per-field numeric grammar
- `vectors/`: raw-input → accept/reject → digest vectors, program-callback
  value vectors, frame protocol cases, read-scope leakage cases
- `eras.json`: protocol-era capability table (`2025-11-25`, `2026-07-28`)

Nothing here is stable until the profile is accepted.

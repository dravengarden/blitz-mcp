# blitz-manifest

Validation of Blitz operation manifests ([schema](../../spec/manifest.schema.json))
and the single reference generator for program-facing artifacts.

- Enforces what JSON Schema cannot: every integer field has a declared
  numeric grammar and no grammar entry is stale, manifests contain only
  integer numbers (canonical hashing), the supported schema subset, valid and
  non-reserved TypeScript names, and the v1 action contract (no confirmation,
  long-running or external-effect actions; `idempotent_by_scoped_id` needs a
  string `id_field`).
- `revision` is `sha256:` over the RFC 8785 serialization of the manifest.
- `declarations` renders `declare namespace api { ... }` for read operations
  only; actions never become callable from programs.
- `help` renders an index plus per-topic declarations and describe-only action
  entries that the runtime filters by grant.

```bash
cargo run --bin blitz-gen -- examples/commerce/manifest.json --out examples/commerce
cargo run --bin blitz-gen -- examples/commerce/manifest.json --out examples/commerce --check
```

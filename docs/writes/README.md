# Blitz Writes

Blitz MCP implements idempotent single-action writes and composed staged atomic write programs directly in `blitz-core::writes`, `blitz-sandbox`, and `blitz-server`.

See the **[Writes & Receipts Guide](../guides/writes-and-receipts.md)** for full usage, API traits, and recovery semantics.

## Implemented Core Guarantees

- **Operation Identity & Fingerprinting (`blitz-core::writes`)**:
  - `OperationId` (1–128 ASCII chars in `[A-Za-z0-9._:-]`) and `validate_domain` (1–64 lowercase ASCII chars).
  - `operation_fingerprint(scope_key, domain, kind, target, canonical_payload)` producing `sha256:<hex>`.
  - Strict conflict rejection (`operation_conflict`) when an `OperationId` is reused with different inputs.
- **Receipt State Machine (`ReceiptStore`, `ReceiptRecord`, `ReceiptStatus`)**:
  - Mutually exclusive states: `Unknown`, `Pending`, `Committed { value }`, `Aborted { error }`.
  - Terminal states are immutable; `Unknown` never proves failure.
  - Pluggable persistence (`ReceiptStore` trait + `MemoryReceiptStore` reference implementation).
- **Staged Atomic Programs (`blitz-sandbox::runtime::WriteSession`)**:
  - `ExecutionMode::StagedWrite { max_mutations }` routes writes through `WriteSession::stage(...)`.
  - **Taint-on-caught-refusal**: any refused broker call taints the session even if guest JS catches the thrown error, guaranteeing rollback via `WriteSession::abort(...)` instead of partial commit.
- **MCP Surface (`blitz-server`)**:
  - `execute` accepts either `{ action, arguments, operation, domain? }` (single action via `ActionExecutor`) or `{ program|code, operation, domain?, language? }` (staged program via `WriteSessionFactory`).
  - `receipt` resolves `{ operation, domain? }` via `ReceiptResolver`.

## Future Formal Verification Track

For multi-replica distributed storage backends (PostgreSQL / consensus clusters), a future formal TLA+ model will extend the single-domain receipt invariants to cover cross-replica failover, lease fencing, and external webhook/side-effect outboxes.

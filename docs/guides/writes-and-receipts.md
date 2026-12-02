# Writes & Receipts Guide

Blitz MCP supports both **single-action idempotent writes** and **composed staged atomic write programs**, backed by a unified `OperationId` and `ReceiptStore` state machine.

## Write Safety Invariants

1. **Explicit Operation Identity**: Replay-safe `execute` calls require a caller-supplied `operation` (`OperationId`: 1–128 ASCII characters in `[A-Za-z0-9._:-]`). The receipt `domain` is declared in the operation manifest (`action.domain`) and supplied by callers when polling `receipt`.
2. **Canonical Input Fingerprinting**: `operation_fingerprint(scope_key, domain, kind, target, canonical_payload)` binds the `OperationId` to the caller's scope, domain, execution mode (`action` vs `program`), target, and canonicalized input bytes.
3. **Strict Idempotency & Conflict Detection**:
   - Replaying the same `OperationId` with the **same fingerprint** returns the stored receipt (`AlreadyCommitted`, `AlreadyAborted`, or `InFlight`) without re-executing side effects.
   - Replaying the same `OperationId` with a **different fingerprint** is always rejected with `operation_conflict` (non-retryable).
4. **Mutually Exclusive Receipt States**:
   - `Unknown` — no record observed (never proves the operation failed; inspect state or retry with the *same* `OperationId` and identical input).
   - `Pending` — currently executing; do not invent a new `OperationId`.
   - `Committed { value }` — durable terminal success.
   - `Aborted { error }` — durable terminal failure (no effects committed).
5. **Taint-on-Caught-Refusal (Staged Programs)**: Inside a composed write program, if *any* broker call or staged mutation is refused, the broker marks the `WriteSession` as tainted **even if guest JavaScript catches the exception in `try { ... } catch {}`**. Tainted sessions always roll back and never commit.

## Mode 1: Single-Action Idempotent `execute`

Call `execute` with `action`, `arguments`, and `operation` (the server resolves `domain` from the manifest's `action.domain`):

```json
{
  "operation": "cancel-order-20261202-001",
  "action": "orders.cancel",
  "arguments": { "id": "ord_123", "reason": "customer_request" }
}
```

On the server side, implement `blitz_server::ActionExecutor`:

```rust
use blitz_core::writes::{ExecuteOutcome, OperationId, WriteError};
use blitz_sandbox::broker::Grant;
use blitz_server::ActionExecutor;
use serde_json::Value;

struct MyActions { /* db + receipt store */ }

impl ActionExecutor for MyActions {
    fn execute_action(
        &self,
        grant: &Grant,
        action: &str,
        arguments: &Value,
        operation: &OperationId,
        domain: Option<&str>,
    ) -> Result<ExecuteOutcome, WriteError> {
        // 1. Validate grant & action scope
        // 2. Claim (scope, domain, operation, fingerprint) in your durable store
        // 3. Apply mutation + write durable receipt atomically
        // 4. Return ExecuteOutcome::Committed { ... } or AlreadyCommitted { ... }
        let _ = (grant, action, arguments, operation, domain);
        todo!("claim idempotency key, apply mutation, commit durable receipt")
    }
}
```

## Mode 2: Composed Staged Atomic Write Programs

Call `execute` with `program` (or `code` when `accept_code_alias: true`), `operation`, and optional `language` (`"ts"` or `"js"`):

```json
{
  "operation": "reconcile-batch-20261202-001",
  "language": "ts",
  "program": "const open = await api.orders.list({ limit: 5 }); for (const o of open.items) { if (o.stale) await api.orders.cancel({ id: o.id, reason: 'expired' }); } return { scanned: open.items.length };"
}
```

How `blitz-sandbox` executes staged write programs:

1. `WriteSessionFactory::open_session(grant, operation, domain, fingerprint)` creates a `WriteSession` bounded to `max_mutations`.
2. During execution, read operations run against a consistent snapshot and write operations (`kind: "write"`, `action.staged: true`) invoke `WriteSession::stage(operation, args, ctx)`.
3. If any call fails or exceeds `max_mutations`, the broker marks the session tainted and invokes `WriteSession::abort(reason)` at teardown — even if the JS program caught the error and returned normally.
4. Only if the program completes cleanly without taint and without cancellation does `BlitzService` invoke `WriteSession::commit(program_value)`, which persists all staged mutations and the durable receipt atomically.

## Mode 3: Resolving Uncertain Outcomes (`receipt`)

When a network drop, timeout, or transport disconnect leaves an `execute` call uncertain, the agent calls `receipt` with the **original `operation`** (and `domain` if used):

```json
{
  "operation": "cancel-order-20261202-001",
  "domain": "orders"
}
```

Response:

```json
{
  "operation": "cancel-order-20261202-001",
  "domain": "orders",
  "status": "committed",
  "recorded_at_ms": 1796178014566,
  "value": { "cancelled": true }
}
```

- `committed` → already durable; do not retry under a new ID.
- `pending` → still running; wait and re-check `receipt`.
- `aborted` → cleanly rolled back; fix inputs and use a new `OperationId` if needed.
- `unknown` → no record found; safe to retry with the **exact same `OperationId` and identical inputs** (or inspect target state).

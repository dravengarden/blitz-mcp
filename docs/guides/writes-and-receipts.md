# Application writes, approvals and recovery in v2

The previous Blitz Writes/CodeAct `execute` and `receipt` contract is
archived on
[release/v0.1](https://github.com/dravengarden/blitz-mcp/blob/release/v0.1/docs/guides/writes-and-receipts.md)
([v0.1.1](https://github.com/dravengarden/blitz-mcp/tree/v0.1.1)).
There is no mandatory v2 write dispatcher, staged transaction session,
receipt store or sandbox. Standard application-specific MCP tools can
make authorized changes, but their effect semantics remain the host's
responsibility.

## Design a write contract

For each operation decide:

- What resource is affected, what inputs and outputs are valid, which
  current authorization scopes and state preconditions are required.
- Whether the action is read-only, destructive, idempotent or externally
  visible. Review annotations against implementation; they are hints
  rather than policy.
- Whether an explicit human decision is required. The host obtains that
  decision, not the model or a remotely supplied instruction file.
- Which persistent application record can reconcile a lost result,
  distinguish a retry from a different intent, and handle a partially
  failed effect. Document any limits to transactional atomicity, such
  as non-transactional external backends.

Do not assume that a stateless request identifier is an idempotency
key, a task ID is a receipt, or an accepted form can be replayed forever.
If exactly-once-like behavior is required, define a separate scoped
application idempotency/transaction protocol backed by its own durable
records and recovery policy. Validate current grants and the exact
intent on every call, including retries.

## Missing human input: MRTR

If a short operation requires confirmation or a choice, return
`resultType: "input_required"` with an authenticated opaque
`requestState` and keyed Form or URL Mode elicitation requests.
The host collects actual responses under its interaction policy; decline
or cancel prevents the gated effect. The subsequent RPC includes the
original method and arguments, state and keyed `inputResponses`.
The service authenticates the state, checks expiry, caller, method,
tool, planned arguments and schema, validates responses, and
reauthorizes. Tokens may be signed, not encrypted: never include
secrets, and use managed keys and a tested replay policy.

In the [Rust example](../../examples/rust-ops-mrtr-tasks/README.md),
an authored staging snapshot is removed from an in-memory set only
after exact confirmation; a repeated removal of the same absent
synthetic ID is a no-op. Its state/key is process-local. It illustrates
MRTR and a narrow idempotent domain effect, not generalized write
transactions or production recovery.

## Durable work: Tasks

Negotiate `io.modelcontextprotocol/tasks`. Persist the task record
*before* publishing its flat `resultType: "task"`. Workers have an
application-owned schedule and permission policy; clients use
`tasks/get`, `tasks/update` for pending input and
`tasks/cancel` for cooperative cancellation. Honor TTL, ownership
and suggested poll pacing. A cancel RPC acknowledges a request,
not a terminal cancellation; completion can win the race. Terminal
records cannot be resurrected. Separate task status from the
application's actual effect/result.

Memory stores survive independent requests within a process. SQLite
adapters give local restart-persistent task records; they do not
ensure a crashed worker resumes, provide a distributed transaction
or persist an external effect. Implement durable job admission,
cleanup, scheduling/recovery and outcome reconciliation where needed.

## Handling an uncertain response

| Situation | Application/client policy |
| --- | --- |
| Access, validation or precondition refusal | Stop that operation; correct authorized input or review policy; do not bypass the refusal |
| Input pending or declined | Follow the negotiated input protocol; never invent approval |
| Task still working | Poll its original authorized handle at a bounded interval |
| Cancellation requested | Inspect actual task status; do not infer rollback |
| Response lost and an effect might have occurred | Resolve via the application's trusted effect/idempotency record; otherwise report unknown and do not automatically retry |
| Confirmed no effect and documented retry policy | Retry only the same authorized intent within that policy |

Read the [human-in-the-loop chapter](../../knowledge/mrtr-tasks-and-apps.md)
for exact MRTR/Tasks wire examples and UI integration. UI actions still
need the same server checks. In the separately opted-in
[draft filesystems projection](../../knowledge/frontier-2027-03-30.md),
revision predicates provide virtual-resource concurrency checks; they
are not a replacement for a domain write transaction.

## Verify

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py
nix develop --no-update-lock-file -c examples/rust-ops-mrtr-tasks/smoke.sh
```

Shared vectors test continuation bindings, task-state transitions,
persistence-before-create and cancellation races. The Rust smoke
checks restart-persistent records with a temporary database. The
host must additionally verify its actual effects, authorization,
crash/retry policy and durable recovery with independent tests.

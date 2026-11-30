# Blitz Writes (separate track, not v1)

Goal: crash-safe, exactly-once-per-key actions. Starts only after v1 P1 and
proceeds spec-first:

1. A standalone write-safety spec plus a formal model (TLA+ or P) that is
   model-checked for duplicate application, lost replies, crashes at every
   step, retries across replicas, revocation and clock behavior.
2. First scope: one PostgreSQL transaction domain per ID namespace, caller-
   supplied immutable target IDs and versions, local effects only. No SQLite,
   external effects, confirmations, Tasks or batches until later revisions.
3. Astra Max reviews the spec and model before implementation.

Required inputs, carried over from the r1–r3 reviews:

- Acceptance is a committed, unique **prepared** record (immutable target IDs,
  version, handler revision); the claim, local mutation and terminal receipt
  then commit together. A rolled-back attempt can never re-resolve a target.
- One authoritative transaction domain per ID namespace; `execute` and
  `receipt` route to it; gated under concurrent claims, lost commit replies
  and failover. SQLite only as one fenced writer, later.
- Write scope: Rust remains the policy decision point; per-host enforcement is
  gated; scoped mutation handles; old-row/new-row constraints; grant epoch
  validated at commit; recovery bound to the original grant.
- Caller-supplied IDs: client helper journals intent-to-ID before transport and
  reuses it on resume; semantic digest over versioned inputs; bounded future
  skew at admission; durable nondecreasing acceptance cutoff shared with GC;
  tombstone deletion only after every writer rejects the interval; outstanding
  lookup before expiry; per-principal reservation quotas.
- Lookup states are exclusive: `unseen/unknown` until a committed
  preparation is visible, `in-flight` while prepared, the stored outcome after
  terminal commit; caller-key ownership, a conflict
  result for reuse with different inputs, and current authorization for
  receipt lookup so collisions never disclose another caller's result.
- Failover durability: define the failover-durable acceptance point; every
  accepted (not only acknowledged) preparation and terminal effect survives
  promotion (synchronous commit, fencing), or the namespace closes when that
  history cannot be proved.
- Progress after preparation: executable handler revisions and immutable
  inputs are retained until every prepared record is terminal, or a modeled
  terminal no-effect transition exists; progress is model-checked.
  terminal receipts are served independently of installed handler revisions;
  never-sent and ambiguous outcomes are distinct.
- External effects (later): persisted provider key, attempt state and
  conservative retry deadline before sending; fenced dispatchers;
  authoritative outcome evidence after the deadline; otherwise `uncertain`.
- Confirmations (later): approval, reservation and dispatch serialized with
  exactly one applied effect per key; legacy elicitation and modern MRTR wire
  fixtures; `tasks/update` when an existing task needs approval.
- Tasks (later): job, reservation and task mapping committed together before
  the job becomes runnable; lookup by root ID; terminal outcome retained after
  task expiry; legacy `tasks/result` and modern `tasks/get` fixtures.
- Batches (later): durable per-step states and saved dependency results;
  uncertain steps stop dependents; resume skips every committed step.

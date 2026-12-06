# Defensive audit sheet

| Invariant | Evidence to examine | Required design |
| --- | --- | --- |
| Peer/catalog trust | Reviewed origin, pin set, canonical snapshots | Fail closed on drift; separate review of any new pin |
| Skill file identity | Complete static manifest and verified reads | Raw size/hash, entrypoint metadata, scope; no unlisted bytes |
| Verified grant | Host verifier integration and policy tests | Exact resource/audience, issuer and permitted operation scopes |
| Metadata/proof | CIMD fetch outcomes, DPoP verifier/replay integration | Explicit draft gate; decoded shape insufficient |
| Tenant views | Lists, read paths, cache and stream authorization | Whole trusted context; private results and revoke/invalidate |
| Long work | Continuation bindings, task transitions, storage | Reauthorization; persist before handle, bounded polling/cancel |
| UI | Resource binding, separate summary and host sandbox | Explicit CSP, no automatic trust from a UI click |
| Static metadata | Valid schemas, accurate annotations, bounded findings | Runtime validation and declared-effect review remain necessary |
| Export | Trace propagation versus sink attributes | No secrets, content, unbounded IDs/strings; upstream instrumentation reviewed |

Use `verified`, `refused as intended`, `defect` and `unknown` as review
outcomes. Report a defect with the failed invariant and safest scoped fix,
not exploit instructions or sensitive contents. Do not convert missing
verification hooks into assumed success. Real deployment review requires
its own authorization and independently tested host policies.

---
name: blitz-security-audit
description: Review a Blitz v2 integration defensively for catalog and Skills drift, verified grants, OAuth resource binding, schema and annotation hygiene, bounded resources and safe telemetry.
license: Apache-2.0
---

# Defensive security review of an MCP integration

Use for an authorized code/catalog review and synthetic local verification.
Do not attempt intrusion, discover secrets, construct credentials or
initiate an identity flow. A failing access/integrity check is a reason to
stop use and fix policy, not bypass it.

## Procedure

1. Define the trusted origin, expected released revision and SDK pins,
   authorized caller/operation scopes and approved static catalog. Keep
   proposed future extensions disabled unless the review explicitly
   covers an opted-in draft. Trace trust boundaries in code and
   authored fixtures, not private traffic.
2. Review exact ordered `tools/list`, Server Card and SEP-2640 manifest
   snapshots. Check the canonical SHA-256 lockfile against the expected
   complete pin set; missing, extra or changed pins fail closed.
   File integrity separately uses exact raw/decoded bytes, size,
   membership and entrypoint frontmatter. Bind approval to origin,
   authorization context and manifest; do not automatically refresh
   pins. Dynamic contents lack content-bound approval.
3. Inspect the resource-server verification hook and trusted grant
   mapping. Check OAuth 2.1/RFC 9728 resource metadata, exact RFC 8707
   audience, RFC 9207 issuer, PKCE S256 and step-up insufficient-scope
   handling. Stable CIMD uses draft-00 and direct exact-ID fetch
   validation; draft-03 is preview-only. DPoP needs the actual
   signature and replay hooks in addition to decoded binding checks.
   Token exchange needs a deliberate trusted downstream scope;
   never forward credentials blindly. Do not test with live secrets.
4. Check authorization before every list/read/get/write/continuation/task
   action and subscription. Review root/scheme/byte guards, tenant and
   TTL partitioning, shared-storage ownership, revocation and
   cancellation/idempotence boundaries. MRTR must bind caller, original
   operation, arguments, pending input and expiry; approval is
   host-owned. UI HTML must be sandboxed by the host with resource CSP.
5. Use the SDK's defensive static auditors for strict-output schema
   compatibility, annotation consistency with handler effects, and
   tool/skill metadata hygiene. Treat findings as review input, not
   runtime access enforcement. Confirm telemetry has only allowed
   bounded enums and numeric measurements; do not export untrusted
   strings, identifiers, payloads or baggage.
6. Use [the audit sheet](references/audit-sheet.md) for the review
   record. Run positive/negative synthetic tests for guards and
   drift. Do not infer real authentication or system security from
   decoded fixture checks. Recommend bounded fixes and verification.

## Local checks

From the checked-out v2 source, without live credentials:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c python3 tools/check_knowledge.py
nix develop --no-update-lock-file -c cargo test -p blitz-security --all-features --locked
(cd sdk/go && nix develop ../.. --no-update-lock-file -c go test -race ./security)
```

The TS suite is `packages/ts/test/security.test.mjs` (after locked
install/build); Python is `packages/python/tests/test_security.py`
(in locked uv environment). Run their README verification commands as
needed. Read `spec/2026-07-28/security.schema.json`,
`conformance/security/vectors.json` and
`knowledge/supply-chain-and-auth.md` for the local contracts and
limitations. If the skill is served remotely, use its verified reference
and authorized documentation/evidence; do not assume local paths or
invent completed tests.

## Output

Report each reviewed invariant, severity, evidence location or unknown,
protective behavior, recommended remediation and test. Redact all
sensitive material; publish synthetic data only. State unresolved
host-verifier, sandbox, storage and authorization assumptions explicitly.
Do not claim certification or change access/pins outside a reviewed
authorization decision.

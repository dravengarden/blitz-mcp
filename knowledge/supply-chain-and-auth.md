---
id: supply-chain-and-auth
title: "Chapter 6 — Supply-Chain Pinning & Auth: SHA-256 Lockfile Pinning, OAuth 2.1, RFC 8707, CIMD & DPoP"
direction: decision-guide
confidence: provisional
sources:
  - spec/2026-07-28/security.schema.json
  - conformance/security/vectors.json
  - conformance/skills/vectors.json
  - conformance/README.md
  - crates/blitz-security/tests/security.rs
  - packages/ts/test/security.test.mjs
  - sdk/go/security_conformance_test.go
  - packages/python/tests/test_security.py
  - spec/README.md
model_and_client: "No live credentials or OAuth flow; decoded synthetic claims, deterministic audit and lockfile tests and injected verification hooks"
workload_scope: "Reviewed MCP catalogs and instructions, verified access grants and per-resource/operation authorization"
sample_size: "18 shared security vectors plus native security test suites and Skills integrity cases; zero live identity or model trials"
order_and_cache_control: "Fixed hashes, metadata and verification outcomes; no production issuer or provider-cache observations"
promotion_criteria: "Require independent review of trust roots, actual signature/replay integration, scope revocation and catalog drift across replicas; powered cache-controlled A/B with decision_rule_ab_v1 go only for empirical efficiency/outcome claims"
---

# 6. Supply-chain pinning and authorization

A client must answer two different questions before it calls a tool:
is this the reviewed tool contract from the intended server, and is the
current caller authorized to use it? A hash pin helps with the first;
OAuth access control helps with the second. Neither certifies the tool's
implementation or authorizes content simply because it came from the
network.

The library's defensive mechanisms are intentionally composable. Define
the trust anchor and application access policies first, then select a
client lockfile, static audit, bearer middleware and any needed proof
verification. Use an identity implementation appropriate to the host.
Blitz is not an authorization server or an automatic login agent.

## 6.1 Pin descriptions, not trust to a newly fetched hash

Store reviewed SHA-256 pins for the `tools/list` snapshot, the Server
Card and each relevant skill manifest. The shared lockfile is versioned,
with a mapping from pin labels to digests; labels are application-chosen.
The `lockfile-verified` fixture uses:

```json
{
  "version": 1,
  "pins": {
    "tools/list": "sha256:a7737c27d7e92030c6cfe89ff42f14f0511914b0d90f7364ecdca27b750a95d0",
    "server-card": "sha256:cb21d4050faa43d2d4012ce25eab6856a94b064485aebf392f7387bdef58efd6",
    "skills/manifest": "sha256:7777db9def9f0dcc8f9d521640c20329820a32179a29ca830482138c0e6ad6fb"
  }
}
```

These are hashes of three authored snapshots in
[conformance/security/vectors.json](../conformance/security/vectors.json),
not approved pins for any deployment. Canonical snapshot hashes use the
Blitz restricted JSON encoding: unique ASCII keys ordered recursively,
array order preserved, compact UTF-8, Unicode scalar strings and safe
integer numbers. See the canonicalization section of
[conformance/README.md](../conformance/README.md). Do not call it a
general-purpose JSON Canonicalization Scheme; an unsupported value
requires a defined policy, not lossy stringification.

Individual skill files are a separate layer: their SHA-256 hashes cover
exact decoded bytes, without JSON encoding or text normalization.
The manifest snapshot includes that file inventory and frontmatter. A
matching manifest pin does not remove the need to verify each read.

Adopt a simple review lifecycle:

1. Acquire the intended server identity using trusted configuration,
   authenticated transport and authorization, and capture the exact
   catalog/card/manifest for the intended view.
2. Review the operations, schemas, annotations, instructions, associated
   origins and application policy. Use a deterministic local audit to
   support, not replace, that review.
3. Create a lockfile from the reviewed snapshots. Store it through a
   separate trusted distribution or source-control channel. Bind its
   use to the intended origin, application version, negotiated feature
   set and authorization view. Avoid committing private catalogs or
   private identifiers.
4. Verify the expected complete set of snapshot pins before exposing
   descriptions/instructions. A missing, extra or changed pin is a
   failure, as is a file not in its static manifest.
5. On drift, quarantine the new descriptions as untrusted review input,
   invalidate affected approvals and caches, and repeat the review.
   Never regenerate trust automatically from a mismatching response.

Hash pinning detects drift relative to a trusted baseline. It is neither
a signature by the service owner nor proof that a backend still behaves
as advertised. TLS verifies the peer according to its trust model;
authorization controls access; application tests verify declared effects.

## 6.2 OAuth 2.1: resource and operation boundaries

At an HTTP resource server, validate bearer credentials through a host
verification hook. The hook is responsible for authenticating the
credential (e.g. a trusted issuer's signature/keys or introspection) and
enforcing expiry and relevant revocation policy. Pass only verified grants
into Blitz's resource and scope checks. Do not derive identity from
`params._meta`, routing headers, a task ID, or skill text.

For a synthetic read/write notes service named
`https://example.test/mcp`, its RFC 9728 protected resource metadata
may be:

```json
{
  "resource": "https://example.test/mcp",
  "authorization_servers": ["https://auth.example.test"],
  "scopes_supported": ["notes:read", "notes:write"],
  "bearer_methods_supported": ["header"]
}
```

The well-known metadata URL for this resource includes its path:
`https://example.test/.well-known/oauth-protected-resource/mcp`.
Configure it rather than reconstructing a trusted resource identity
from arbitrary inbound header values. Require an exact match to the
resource indicator/audience (RFC 8707); a grant for some other service is
not sufficient. Validate the authorization response issuer against the
chosen issuer (RFC 9207) and the pinned authorization-server metadata;
the supported profile requires PKCE `S256`.

| Resource-server outcome | HTTP response in Blitz's policy |
| --- | --- |
| Missing bearer credential | 401, challenge with protected-resource metadata |
| Malformed credential delivery or query-string token | 400 `invalid_request` |
| Unverified/invalid credential or mismatching resource audience | 401 `invalid_token` |
| Verified grant but missing operation scope | 403 `insufficient_scope` with required scopes and resource metadata |
| Valid grant for this resource and scopes | Continue to operation-level application authorization |

For the step-up case, a client must stop the denied operation and let its
host manage a legitimate consent/authorization decision. Do not silently
expand scopes or retry with an unrelated credential. The integration's
trusted grant must carry enough context to partition tenant data and
caches: a username alone is not a full authorization context.

Apply this boundary consistently to resource and skill visibility,
overflow reads, task polling and updates, continuations, streams and
ordinary tools. Access decisions are per request; cache hints and an
approved skill never supersede current grants. Protect secrets in
application-managed storage and avoid putting credentials in URLs,
instructions, snapshots or telemetry.

## 6.3 CIMD and proof of possession

A Client ID Metadata Document (CIMD) treats the HTTPS client identifier
as a retrievable metadata document, instead of requiring Blitz to
implement a dynamic client registration compatibility flow. The stable
profile implements validation of **draft-00**. Compare the document's
`client_id`, requested ID and actual fetched ID exactly; validate the
configured HTTPS identifier/path and require a direct successful fetch,
not redirects. The host owns network retrieval, origin/egress policy,
size and timeout limits. Blitz checks the supplied document and fetch
outcome; it does not automatically visit a URL. Draft-03 belongs only
to the explicitly opted-in preview and tightens path requirements (see
Chapter 8).

DPoP (RFC 9449) is a proof-of-possession mechanism that binds a token use
to a key and the request. Treat decoded claims as untrusted until the
verification chain succeeds. The shape checker recognizes the
`dpop+jwt` type, an allowed asymmetric algorithm, public JWK, and the
required method, target URI, time and unique proof ID claims. Binding
helpers check the original method, target (excluding query), age/clock
policy, token hash, expected nonce and token confirmation-key thumbprint
where applicable. Production correctness requires the actual signature
verification and an atomic, time-bounded replay guard, both supplied by
the host. A test that supplies `verified: true` or checks only decoded
structure does not authenticate a real proof. For multiple replicas,
the replay decision must be consistent across the relevant scope.

The RFC 8693 token-exchange helpers validate request and response shapes
for deliberate downstream exchange. The host selects the trusted
issuer/target, allowed resource and scope and performs any authorized
exchange; no helper should forward an original access token blindly to an
unrelated backend.

See the [profile source references](../spec/README.md#released-profile)
for these RFCs and draft revisions. Use a vetted identity and
cryptographic implementation; the repository's synthetic policy fixtures
are not an end-to-end security certification.

## 6.4 Auditing tool and skill contracts

Before a catalog is pinned, lint its application schemas and annotations.
A JSON Schema that is valid in MCP is not necessarily accepted by a
provider's restricted structured-output mode. For the strict subset,
use closed objects (`additionalProperties: false`), require declared
properties as appropriate (model optional values explicitly when needed),
and check nested objects in arrays and referenced definitions. The
static linter flags incompatible keywords/shapes; a clean result is local
subset compatibility, not a universal provider acceptance guarantee.
Keep runtime input/output validation independent of these lint hints.

Compare `readOnlyHint`, `destructiveHint`, `idempotentHint` and
`openWorldHint` against reviewed handler behavior. An annotation is a
hint, not an enforcement mechanism. Review metadata and skill contents
for hidden text, unsafe instruction boundaries and credential-like data;
remove unnecessary instructions. Scanner findings are bounded diagnostics
for a reviewer, not a license to trust every unflagged string.

SDK integration points:

| Language | Resource-server middleware | Lockfile / static audit |
| --- | --- | --- |
| TypeScript | `withBearerAuth` and host `verifyToken` | `createLockfile`, `verifyLockfile`, `auditTools`, `auditSkillMetadata` |
| Rust | `BearerAuthLayer` and `TokenVerifier` | `Lockfile`, `audit_tools`, `audit_skill_metadata` |
| Go | `RequireBearer` and `TokenVerifier` | `CreateLockfile`, `VerifyLockfile`, `AuditTools`, `AuditSkillMetadata` |
| Python | `BearerAuthMiddleware` and `TokenVerifier` | `create_lockfile`, `verify_lockfile`, `audit_tools`, `audit_skill_metadata` |

The host populates the downstream trusted principal and permissions from
the verified grant. Mounting a middleware without the necessary
verification hook and per-operation checks is not a protected deployment.

## 6.5 Lab: defensive verification and review gate

From the root, run the model-free reference checks and the native
security suites:

```sh
nix develop --no-update-lock-file -c python3 tools/check_conformance.py --skills-dir skills/
nix develop --no-update-lock-file -c cargo test -p blitz-security --all-features --locked
(cd packages/ts && nix develop ../.. --no-update-lock-file -c bash -eu -c 'npm ci && npm run build && node --test test/security.test.mjs')
(cd sdk/go && nix develop ../.. --no-update-lock-file -c go test -race ./security)
(cd packages/python && nix develop ../.. --no-update-lock-file -c bash -eu -c 'uv sync --locked --all-groups && uv run --locked pytest tests/test_security.py')
```

The 18 shared security vectors cover decoded metadata and proof shapes,
audience/scope, issuer and lockfile equality, not real OAuth or signature
validation. The native suites exercise additional middleware, hooks and
audits with local synthetic values. Review the host's own credential
verification, authority mapping, proof replay policy, trust-root changes
and cache/approval invalidation before using any real service. The
[security-audit skill](../skills/blitz-security-audit/SKILL.md) turns
this into a bounded defensive workflow.

The next chapter explains how to observe outcomes without leaking the
secrets or instructions these policies protect, and how to choose an
agent-facing presentation on the basis of evidence rather than a slogan.

// Package security provides the stable Blitz MCP security module for MCP
// 2026-07-28: an OAuth 2.1 resource server (RFC 9728 metadata, RFC 8707
// audience binding, RFC 6750 bearer challenges and step-up scopes), RFC 9207
// issuer checks, client ID metadata document (CIMD draft-00) checks, decoded
// DPoP (RFC 9449) binding checks, an RFC 8693 token exchange adapter,
// SHA-256 lockfile pinning of canonical snapshots, and a static CI auditor
// for tool and skill metadata.
//
// The package never parses or verifies JWTs or JWS signatures itself.
// Cryptographic verification is delegated to host-supplied hooks
// ([TokenVerifier], [DPoPSignatureVerifier]) built on the host's JOSE
// library, and replay state to a [DPoPReplayGuard].
//
// Every refusal is reported as an error whose Error() value is a bounded
// snake_case reason (for example "invalid_metadata"). Errors never contain
// tokens, credentials, or arguments. Compare them with [errors.Is] against
// the exported sentinel values.
//
// The package depends only on the standard library and the shared protocol
// package. It does not import the experimental 2027-03-30 package; draft-03
// CIMD handling is reachable only when a caller explicitly passes a preview
// validator in [CIMDOptions].
package security

import "errors"

// Bounded refusal reasons. Each sentinel's Error() is the reason string.
var (
	// ErrInvalidMetadata reports invalid RFC 9728 or RFC 8414 metadata.
	ErrInvalidMetadata = errors.New("invalid_metadata")
	// ErrInvalidResource reports a resource identifier that cannot yield a
	// protected resource metadata URL.
	ErrInvalidResource = errors.New("invalid_resource")
	// ErrInvalidPolicy reports a resource server policy that cannot be
	// safely rendered into a WWW-Authenticate header.
	ErrInvalidPolicy = errors.New("invalid_policy")
	// ErrInvalidToken reports a missing, malformed, unverified, or
	// wrong-audience access token.
	ErrInvalidToken = errors.New("invalid_token")
	// ErrInsufficientScope reports a verified token lacking required scopes.
	ErrInsufficientScope = errors.New("insufficient_scope")

	// ErrUnsupportedDraft reports a CIMD draft that was not opted into.
	ErrUnsupportedDraft = errors.New("unsupported_draft")
	// ErrInvalidDocument reports an invalid client ID metadata document.
	ErrInvalidDocument = errors.New("invalid_document")
	// ErrIdentifierMismatch reports a client identifier that differs from
	// the requested or fetched URL.
	ErrIdentifierMismatch = errors.New("identifier_mismatch")
	// ErrInvalidFetch reports a CIMD fetch that was redirected or not 200.
	ErrInvalidFetch = errors.New("invalid_fetch")

	// ErrInvalidDPoP reports a decoded DPoP proof with an invalid shape.
	ErrInvalidDPoP = errors.New("invalid_dpop")
	// ErrDPoPMethodMismatch reports an htm claim that differs from the
	// request method.
	ErrDPoPMethodMismatch = errors.New("dpop_method_mismatch")
	// ErrDPoPURLMismatch reports an htu claim that differs from the request
	// URL (query and fragment excluded).
	ErrDPoPURLMismatch = errors.New("dpop_url_mismatch")
	// ErrDPoPStale reports a proof issued too far in the past or future.
	ErrDPoPStale = errors.New("dpop_stale")
	// ErrDPoPAthMismatch reports an ath claim that does not hash the
	// presented access token.
	ErrDPoPAthMismatch = errors.New("dpop_ath_mismatch")
	// ErrDPoPNonceMismatch reports a missing or different server nonce.
	ErrDPoPNonceMismatch = errors.New("dpop_nonce_mismatch")
	// ErrDPoPKeyMismatch reports a proof key whose thumbprint differs from
	// the token's confirmation (cnf.jkt).
	ErrDPoPKeyMismatch = errors.New("dpop_key_mismatch")
	// ErrDPoPSignature reports a failed or unavailable signature check.
	ErrDPoPSignature = errors.New("dpop_signature")
	// ErrDPoPReplay reports a reused or unrecordable proof identifier.
	ErrDPoPReplay = errors.New("dpop_replay")

	// ErrInvalidTokenExchange reports an invalid RFC 8693 request or
	// response.
	ErrInvalidTokenExchange = errors.New("invalid_token_exchange")

	// ErrInvalidLockfile reports a lockfile that is not a valid version 1
	// document.
	ErrInvalidLockfile = errors.New("invalid_lockfile")
	// ErrDigestMismatch reports drift between pins and observed snapshots.
	// [VerifyLockfile] and [VerifySnapshot] return a *[DigestMismatchError]
	// that matches it with [errors.Is].
	ErrDigestMismatch = errors.New("digest_mismatch")
)

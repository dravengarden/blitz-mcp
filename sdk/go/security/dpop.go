package security

import (
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"regexp"
	"strings"
	"time"

	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
)

// DPoP defaults.
const (
	// DefaultDPoPMaxAge is the default maximum proof age.
	DefaultDPoPMaxAge = 300 * time.Second
	// DefaultDPoPClockSkew is the default tolerance for proofs issued in
	// the future.
	DefaultDPoPClockSkew = 60 * time.Second
	// maxSafeInteger is the largest integer exactly representable in JSON
	// interoperable numbers.
	maxSafeInteger = 9007199254740991
)

// JWK is a decoded JSON Web Key. Only public EC (P-256, P-384), RSA, and
// OKP (Ed25519) keys are accepted in DPoP proofs.
type JWK map[string]any

// DPoPHeader is the decoded JOSE header of a DPoP proof.
type DPoPHeader struct {
	// Typ must be "dpop+jwt".
	Typ string `json:"typ"`
	// Alg is an asymmetric algorithm: ES256, ES384, RS256, PS256, or EdDSA.
	Alg string `json:"alg"`
	// JWK is the embedded public key.
	JWK JWK `json:"jwk"`
}

// DPoPClaims are the decoded claims of a DPoP proof.
type DPoPClaims struct {
	// JTI is the unique proof identifier.
	JTI string `json:"jti"`
	// HTM is the HTTP method of the request.
	HTM string `json:"htm"`
	// HTU is the https target URI of the request.
	HTU string `json:"htu"`
	// IAT is the issue time in Unix seconds.
	IAT int64 `json:"iat"`
	// ATH is the base64url SHA-256 hash of the access token, when bound.
	ATH string `json:"ath,omitempty"`
	// Nonce is the server-provided nonce, when any.
	Nonce string `json:"nonce,omitempty"`
}

// DPoPProof is a decoded (not signature-verified) DPoP proof.
type DPoPProof struct {
	// Header is the decoded JOSE header.
	Header DPoPHeader `json:"header"`
	// Claims are the decoded claims.
	Claims DPoPClaims `json:"claims"`
}

var (
	dpopAlgs   = map[string]bool{"ES256": true, "ES384": true, "RS256": true, "PS256": true, "EdDSA": true}
	dpopMethod = regexp.MustCompile(`^[A-Z]+$`)
	dpopAth    = regexp.MustCompile(`^[A-Za-z0-9_-]{43}$`)
)

// ParseDPoPProof decodes {"header": ..., "claims": ...} JSON and validates
// its shape, returning [ErrInvalidDPoP] on failure. Unlike decoding into
// [DPoPProof] directly, it rejects missing required members, null members,
// extra top-level members, and an empty ath.
func ParseDPoPProof(data []byte) (DPoPProof, error) {
	raw, err := rawObject(data)
	if err != nil || len(raw) != 2 {
		return DPoPProof{}, ErrInvalidDPoP
	}
	header, ok := raw["header"].(map[string]any)
	claims, ok2 := raw["claims"].(map[string]any)
	if !ok || !ok2 || !hasMembers(header, "typ", "alg", "jwk") || !hasMembers(claims, "jti", "htm", "htu", "iat") {
		return DPoPProof{}, ErrInvalidDPoP
	}
	if ath, present := claims["ath"]; present {
		if s, ok := ath.(string); !ok || s == "" {
			return DPoPProof{}, ErrInvalidDPoP
		}
	}
	var p DPoPProof
	if json.Unmarshal(data, &p) != nil {
		return DPoPProof{}, ErrInvalidDPoP
	}
	if err := ValidateDPoPShape(p); err != nil {
		return DPoPProof{}, err
	}
	return p, nil
}

func hasMembers(m map[string]any, keys ...string) bool {
	for _, k := range keys {
		if _, ok := m[k]; !ok {
			return false
		}
	}
	for _, v := range m {
		if v == nil {
			return false
		}
	}
	return true
}

// ValidateDPoPShape checks the decoded proof structure (type, asymmetric
// algorithm, public JWK, and required claims), returning [ErrInvalidDPoP]
// on failure. It does not verify the signature.
func ValidateDPoPShape(p DPoPProof) error {
	h, c := p.Header, p.Claims
	if h.Typ != "dpop+jwt" || !dpopAlgs[h.Alg] || validPublicJWK(h.JWK) != nil {
		return ErrInvalidDPoP
	}
	if c.JTI == "" || !dpopMethod.MatchString(c.HTM) || !httpsURI(c.HTU, true) || c.IAT < 0 || c.IAT > maxSafeInteger {
		return ErrInvalidDPoP
	}
	if c.ATH != "" && !dpopAth.MatchString(c.ATH) {
		return ErrInvalidDPoP
	}
	return nil
}

// validPublicJWK reports whether jwk is a supported public key.
func validPublicJWK(jwk JWK) error {
	_, err := thumbprintMembers(jwk)
	return err
}

// thumbprintMembers returns the RFC 7638 required members of a supported
// public key, or [ErrInvalidDPoP].
func thumbprintMembers(jwk JWK) (map[string]any, error) {
	if jwk == nil {
		return nil, ErrInvalidDPoP
	}
	for _, private := range []string{"d", "k", "p", "q"} {
		if _, ok := jwk[private]; ok {
			return nil, ErrInvalidDPoP
		}
	}
	member := func(name string) (string, bool) {
		s, ok := jwk[name].(string)
		return s, ok && s != ""
	}
	kty, _ := jwk["kty"].(string)
	var names []string
	switch kty {
	case "EC":
		if crv, _ := jwk["crv"].(string); crv != "P-256" && crv != "P-384" {
			return nil, ErrInvalidDPoP
		}
		names = []string{"crv", "x", "y"}
	case "RSA":
		names = []string{"e", "n"}
	case "OKP":
		if crv, _ := jwk["crv"].(string); crv != "Ed25519" {
			return nil, ErrInvalidDPoP
		}
		names = []string{"crv", "x"}
	default:
		return nil, ErrInvalidDPoP
	}
	out := map[string]any{"kty": kty}
	for _, name := range names {
		v, ok := member(name)
		if !ok {
			return nil, ErrInvalidDPoP
		}
		out[name] = v
	}
	return out, nil
}

// JWKThumbprint computes the RFC 7638 SHA-256 thumbprint (base64url without
// padding) of a supported public key over its required members only.
func JWKThumbprint(jwk JWK) (string, error) {
	members, err := thumbprintMembers(jwk)
	if err != nil {
		return "", err
	}
	b, err := protocol.CanonicalJSON(members)
	if err != nil {
		return "", ErrInvalidDPoP
	}
	sum := sha256.Sum256(b)
	return base64.RawURLEncoding.EncodeToString(sum[:]), nil
}

// AccessTokenHash returns the DPoP ath value of token: the base64url
// (unpadded) SHA-256 of its ASCII bytes.
func AccessTokenHash(token string) string {
	sum := sha256.Sum256([]byte(token))
	return base64.RawURLEncoding.EncodeToString(sum[:])
}

// DPoPExpectation describes the request a proof must be bound to.
type DPoPExpectation struct {
	// Method is the HTTP method of the request.
	Method string
	// URL is the request URL; query and fragment are ignored.
	URL string
	// Now is the verification time.
	Now time.Time
	// MaxAge bounds the proof age; zero or negative means
	// [DefaultDPoPMaxAge].
	MaxAge time.Duration
	// ClockSkew bounds future issue times; zero or negative means
	// [DefaultDPoPClockSkew].
	ClockSkew time.Duration
	// AccessToken, when non-empty, must hash to the ath claim.
	AccessToken string
	// Nonce, when non-empty, must equal the nonce claim.
	Nonce string
	// JKT, when non-empty, must equal the thumbprint of the proof key.
	JKT string
}

func (e DPoPExpectation) window() (maxAge, skew time.Duration) {
	maxAge, skew = e.MaxAge, e.ClockSkew
	if maxAge <= 0 {
		maxAge = DefaultDPoPMaxAge
	}
	if skew <= 0 {
		skew = DefaultDPoPClockSkew
	}
	return maxAge, skew
}

// VerifyDPoPBinding checks a decoded proof against the expected request.
// Checks run in order: shape ([ErrInvalidDPoP]), method
// ([ErrDPoPMethodMismatch]), URL ([ErrDPoPURLMismatch]), freshness
// ([ErrDPoPStale]), access token hash ([ErrDPoPAthMismatch]), nonce
// ([ErrDPoPNonceMismatch]), and key thumbprint ([ErrDPoPKeyMismatch]).
func VerifyDPoPBinding(p DPoPProof, e DPoPExpectation) error {
	if err := ValidateDPoPShape(p); err != nil {
		return err
	}
	if p.Claims.HTM != e.Method {
		return ErrDPoPMethodMismatch
	}
	if stripQuery(p.Claims.HTU) != stripQuery(e.URL) {
		return ErrDPoPURLMismatch
	}
	maxAge, skew := e.window()
	now := e.Now.Unix()
	if p.Claims.IAT > now+int64(skew/time.Second) || p.Claims.IAT < now-int64(maxAge/time.Second) {
		return ErrDPoPStale
	}
	if e.AccessToken != "" && p.Claims.ATH != AccessTokenHash(e.AccessToken) {
		return ErrDPoPAthMismatch
	}
	if e.Nonce != "" && p.Claims.Nonce != e.Nonce {
		return ErrDPoPNonceMismatch
	}
	if e.JKT != "" {
		if jkt, err := JWKThumbprint(p.Header.JWK); err != nil || jkt != e.JKT {
			return ErrDPoPKeyMismatch
		}
	}
	return nil
}

func stripQuery(s string) string {
	if i := strings.IndexAny(s, "?#"); i >= 0 {
		return s[:i]
	}
	return s
}

// DPoPSignatureVerifier verifies the compact JWS signature of a DPoP proof
// with its embedded public key. It is supplied by the host's JOSE library
// and must also confirm that the compact JWS decodes to the given proof.
type DPoPSignatureVerifier interface {
	// VerifySignature returns nil only if compactJWS is validly signed by
	// jwk.
	VerifySignature(ctx context.Context, compactJWS string, jwk JWK) error
}

// DPoPReplayGuard records proof identifiers to reject replays.
type DPoPReplayGuard interface {
	// CheckAndStore atomically records jti until expiresAt and reports
	// whether it was previously unseen.
	CheckAndStore(ctx context.Context, jti string, expiresAt time.Time) (bool, error)
}

// DPoPHooks are the host-supplied hooks used by [VerifyDPoP].
type DPoPHooks struct {
	// Signature verifies the proof signature. Required.
	Signature DPoPSignatureVerifier
	// Replay rejects reused proof identifiers. Required.
	Replay DPoPReplayGuard
}

// VerifyDPoP runs [VerifyDPoPBinding], then the signature hook
// ([ErrDPoPSignature] on failure), then the replay hook ([ErrDPoPReplay]
// when the jti was seen or cannot be recorded). Missing hooks fail closed.
// The jti is retained until the end of the proof's acceptance window.
func VerifyDPoP(ctx context.Context, p DPoPProof, compactJWS string, e DPoPExpectation, hooks DPoPHooks) error {
	if err := VerifyDPoPBinding(p, e); err != nil {
		return err
	}
	if hooks.Signature == nil || hooks.Signature.VerifySignature(ctx, compactJWS, p.Header.JWK) != nil {
		return ErrDPoPSignature
	}
	if hooks.Replay == nil {
		return ErrDPoPReplay
	}
	maxAge, _ := e.window()
	fresh, err := hooks.Replay.CheckAndStore(ctx, p.Claims.JTI, time.Unix(p.Claims.IAT, 0).Add(maxAge))
	if err != nil || !fresh {
		return ErrDPoPReplay
	}
	return nil
}

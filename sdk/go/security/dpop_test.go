package security_test

import (
	"context"
	"errors"
	"sync"
	"testing"
	"time"

	"github.com/dravengarden/blitz-mcp/sdk/go/security"
)

// rfc7638Key is the public RSA key from RFC 7638 section 3.1.
var rfc7638Key = security.JWK{
	"kty": "RSA",
	"n":   "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw",
	"e":   "AQAB",
	"alg": "RS256",
	"kid": "2011-04-29",
}

func TestJWKThumbprint(t *testing.T) {
	got, err := security.JWKThumbprint(rfc7638Key)
	if err != nil || got != "NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs" {
		t.Fatalf("thumbprint = %q, %v", got, err)
	}
	ec := security.JWK{"kty": "EC", "crv": "P-256", "x": "synthetic-x", "y": "synthetic-y", "use": "sig"}
	a, err := security.JWKThumbprint(ec)
	if err != nil {
		t.Fatal(err)
	}
	delete(ec, "use")
	if b, _ := security.JWKThumbprint(ec); a != b || len(a) != 43 {
		t.Fatal("thumbprint must use only required members")
	}
	for _, k := range []security.JWK{nil, {"kty": "oct", "k": "secret-ish"}, {"kty": "EC", "crv": "P-521", "x": "a", "y": "b"}, {"kty": "EC", "crv": "P-256", "x": "a", "y": "b", "d": "c"}, {"kty": "RSA", "n": "", "e": "AQAB"}, {"kty": "OKP", "crv": "X25519", "x": "a"}} {
		if _, err := security.JWKThumbprint(k); !errors.Is(err, security.ErrInvalidDPoP) {
			t.Errorf("%v: got %v", k, err)
		}
	}
}

func TestAccessTokenHash(t *testing.T) {
	// SHA-256("") in base64url without padding.
	if got := security.AccessTokenHash(""); got != "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU" {
		t.Fatalf("got %q", got)
	}
}

func sampleProof(token string) security.DPoPProof {
	return security.DPoPProof{
		Header: security.DPoPHeader{Typ: "dpop+jwt", Alg: "EdDSA", JWK: security.JWK{"kty": "OKP", "crv": "Ed25519", "x": "synthetic-x"}},
		Claims: security.DPoPClaims{JTI: "proof-1", HTM: "POST", HTU: "https://example.test/mcp", IAT: 1785230400, ATH: security.AccessTokenHash(token), Nonce: "n-1"},
	}
}

func TestVerifyDPoPBinding(t *testing.T) {
	p := sampleProof(testToken)
	jkt, err := security.JWKThumbprint(p.Header.JWK)
	if err != nil {
		t.Fatal(err)
	}
	base := security.DPoPExpectation{Method: "POST", URL: "https://example.test/mcp?x=1#f", Now: time.Unix(1785230400, 0), AccessToken: testToken, Nonce: "n-1", JKT: jkt}
	if err := security.VerifyDPoPBinding(p, base); err != nil {
		t.Fatal(err)
	}
	cases := []struct {
		name string
		edit func(*security.DPoPProof, *security.DPoPExpectation)
		want error
	}{
		{"shape", func(p *security.DPoPProof, _ *security.DPoPExpectation) { p.Header.Alg = "HS256" }, security.ErrInvalidDPoP},
		{"shape before method", func(p *security.DPoPProof, e *security.DPoPExpectation) { p.Header.Typ = "jwt"; e.Method = "GET" }, security.ErrInvalidDPoP},
		{"method", func(_ *security.DPoPProof, e *security.DPoPExpectation) { e.Method = "GET" }, security.ErrDPoPMethodMismatch},
		{"url", func(_ *security.DPoPProof, e *security.DPoPExpectation) { e.URL = "https://example.test/mcp/" }, security.ErrDPoPURLMismatch},
		{"future", func(_ *security.DPoPProof, e *security.DPoPExpectation) { e.Now = time.Unix(1785230400-61, 0) }, security.ErrDPoPStale},
		{"old", func(_ *security.DPoPProof, e *security.DPoPExpectation) { e.Now = time.Unix(1785230400+301, 0) }, security.ErrDPoPStale},
		{"custom max age", func(_ *security.DPoPProof, e *security.DPoPExpectation) {
			e.Now = time.Unix(1785230400+11, 0)
			e.MaxAge = 10 * time.Second
		}, security.ErrDPoPStale},
		{"ath", func(_ *security.DPoPProof, e *security.DPoPExpectation) { e.AccessToken = "other" }, security.ErrDPoPAthMismatch},
		{"nonce", func(_ *security.DPoPProof, e *security.DPoPExpectation) { e.Nonce = "n-2" }, security.ErrDPoPNonceMismatch},
		{"key", func(_ *security.DPoPProof, e *security.DPoPExpectation) {
			e.JKT = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
		}, security.ErrDPoPKeyMismatch},
	}
	for _, c := range cases {
		p, e := sampleProof(testToken), base
		c.edit(&p, &e)
		if err := security.VerifyDPoPBinding(p, e); !errors.Is(err, c.want) {
			t.Errorf("%s: got %v; want %v", c.name, err, c.want)
		}
	}
	edge := base
	edge.Now = time.Unix(1785230400+300, 0)
	if err := security.VerifyDPoPBinding(p, edge); err != nil {
		t.Fatalf("max age is inclusive: %v", err)
	}
	edge.Now = time.Unix(1785230400-60, 0)
	if err := security.VerifyDPoPBinding(p, edge); err != nil {
		t.Fatalf("skew is inclusive: %v", err)
	}
}

func TestParseDPoPProof(t *testing.T) {
	good := `{"header":{"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"EC","crv":"P-256","x":"synthetic-x","y":"synthetic-y"}},"claims":{"jti":"j","htm":"POST","htu":"https://example.test/mcp","iat":1785230400}}`
	if _, err := security.ParseDPoPProof([]byte(good)); err != nil {
		t.Fatal(err)
	}
	for _, raw := range []string{
		`{"header":{"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"EC","crv":"P-256","x":"x","y":"y"}},"claims":{"jti":"j","htm":"POST","htu":"https://example.test/mcp"}}`,
		`{"header":{"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"EC","crv":"P-256","x":"x","y":"y"}},"claims":{"jti":"j","htm":"POST","htu":"https://example.test/mcp","iat":1.5}}`,
		`{"header":{"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"EC","crv":"P-256","x":"x","y":"y"}},"claims":{"jti":"j","htm":"POST","htu":"https://example.test/mcp","iat":1,"ath":""}}`,
		`{"header":{"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"EC","crv":"P-256","x":"x","y":"y"}},"claims":{"jti":"j","htm":"post","htu":"https://example.test/mcp","iat":1}}`,
		`{"header":{"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"EC","crv":"P-256","x":"x","y":"y"}},"claims":{"jti":"j","htm":"POST","htu":"http://example.test/mcp","iat":1}}`,
		`{"header":{"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"EC","crv":"P-256","x":"x","y":"y"}},"claims":{"jti":"j","htm":"POST","htu":"https://example.test/mcp","iat":-1}}`,
		`{"header":{"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"EC","crv":"P-256","x":"x","y":"y"}},"claims":{"jti":"j","htm":"POST","htu":"https://example.test/mcp","iat":1},"extra":1}`,
		`{"header":{"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"EC","crv":"P-256","x":"x","y":"y"}},"claims":{"jti":"j","htm":"POST","htu":"https://example.test/mcp","iat":1,"nonce":null}}`,
		`{"header":{"typ":"dpop+jwt","alg":"ES256","jwk":{"kty":"RSA","n":"n","e":"e","p":"p"}},"claims":{"jti":"j","htm":"POST","htu":"https://example.test/mcp","iat":1}}`,
	} {
		if _, err := security.ParseDPoPProof([]byte(raw)); !errors.Is(err, security.ErrInvalidDPoP) {
			t.Errorf("%s: got %v", raw, err)
		}
	}
}

type signatureFunc func(context.Context, string, security.JWK) error

func (f signatureFunc) VerifySignature(ctx context.Context, jws string, jwk security.JWK) error {
	return f(ctx, jws, jwk)
}

type memoryReplay struct {
	mu   sync.Mutex
	seen map[string]time.Time
}

func (m *memoryReplay) CheckAndStore(_ context.Context, jti string, expiresAt time.Time) (bool, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if _, ok := m.seen[jti]; ok {
		return false, nil
	}
	m.seen[jti] = expiresAt
	return true, nil
}

func TestVerifyDPoP(t *testing.T) {
	p := sampleProof(testToken)
	e := security.DPoPExpectation{Method: "POST", URL: "https://example.test/mcp", Now: time.Unix(1785230400, 0)}
	replay := &memoryReplay{seen: map[string]time.Time{}}
	signed := signatureFunc(func(_ context.Context, jws string, jwk security.JWK) error {
		if jws != "header.payload.signature" || jwk["kty"] != "OKP" {
			return errors.New("bad signature")
		}
		return nil
	})
	ctx := context.Background()
	if err := security.VerifyDPoP(ctx, p, "header.payload.signature", e, security.DPoPHooks{Signature: signed, Replay: replay}); err != nil {
		t.Fatal(err)
	}
	if !replay.seen["proof-1"].Equal(time.Unix(1785230400+300, 0)) {
		t.Fatalf("replay window: %v", replay.seen["proof-1"])
	}
	if err := security.VerifyDPoP(ctx, p, "header.payload.signature", e, security.DPoPHooks{Signature: signed, Replay: replay}); !errors.Is(err, security.ErrDPoPReplay) {
		t.Fatalf("replay: %v", err)
	}
	p.Claims.JTI = "proof-2"
	if err := security.VerifyDPoP(ctx, p, "header.payload.forged", e, security.DPoPHooks{Signature: signed, Replay: replay}); !errors.Is(err, security.ErrDPoPSignature) {
		t.Fatalf("signature: %v", err)
	}
	if _, ok := replay.seen["proof-2"]; ok {
		t.Fatal("a proof with a bad signature must not be recorded")
	}
	if err := security.VerifyDPoP(ctx, p, "header.payload.signature", e, security.DPoPHooks{Replay: replay}); !errors.Is(err, security.ErrDPoPSignature) {
		t.Fatalf("missing signature hook: %v", err)
	}
	if err := security.VerifyDPoP(ctx, p, "header.payload.signature", e, security.DPoPHooks{Signature: signed}); !errors.Is(err, security.ErrDPoPReplay) {
		t.Fatalf("missing replay hook: %v", err)
	}
	e.Method = "GET"
	if err := security.VerifyDPoP(ctx, p, "header.payload.signature", e, security.DPoPHooks{Signature: signed, Replay: replay}); !errors.Is(err, security.ErrDPoPMethodMismatch) {
		t.Fatalf("binding runs first: %v", err)
	}
}

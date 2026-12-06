package security

import (
	"context"
	"encoding/json"
	"net/http"
	"strings"
)

// TokenVerifier is the trusted hook that authenticates a bearer token, for
// example by validating a JWT with the host's JOSE library or by RFC 7662
// introspection. It returns a [Grant] with Verified set, or an error. The
// security package never parses tokens itself. Implementations must not
// log the token.
type TokenVerifier interface {
	// Verify authenticates token presented on request r.
	Verify(ctx context.Context, token string, r *http.Request) (Grant, error)
}

// TokenVerifierFunc adapts a function to [TokenVerifier].
type TokenVerifierFunc func(ctx context.Context, token string, r *http.Request) (Grant, error)

// Verify calls f(ctx, token, r).
func (f TokenVerifierFunc) Verify(ctx context.Context, token string, r *http.Request) (Grant, error) {
	return f(ctx, token, r)
}

type grantKey struct{}

// WithGrant returns a copy of ctx carrying grant.
func WithGrant(ctx context.Context, grant Grant) context.Context {
	return context.WithValue(ctx, grantKey{}, grant)
}

// GrantFromContext returns the grant attached by [RequireBearer].
func GrantFromContext(ctx context.Context) (Grant, bool) {
	g, ok := ctx.Value(grantKey{}).(Grant)
	return g, ok
}

// RequireBearer returns net/http middleware that enforces policy. It
// extracts exactly one "Authorization: Bearer <token>" credential (scheme
// case-insensitive), refuses tokens in the query string, calls verifier,
// applies [Authorize], and on success attaches the grant to the request
// context (see [GrantFromContext]) before calling the next handler. On
// failure it responds with the decision status, a WWW-Authenticate
// challenge, and an empty body. The token is never logged.
//
// RequireBearer panics if policy is invalid or verifier is nil, as such
// configuration errors are programming errors.
func RequireBearer(policy Policy, verifier TokenVerifier) func(http.Handler) http.Handler {
	if policy.Validate() != nil {
		panic("security: invalid_policy")
	}
	if verifier == nil {
		panic("security: nil token verifier")
	}
	return func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			token, present, ok := bearerToken(r)
			if !present {
				challenge(w, MissingTokenChallenge(policy))
				return
			}
			invalid := Authorize(policy, Grant{})
			if !ok {
				challenge(w, invalid)
				return
			}
			grant, err := verifier.Verify(r.Context(), token, r)
			if err != nil {
				challenge(w, invalid)
				return
			}
			if d := Authorize(policy, grant); !d.Allowed() {
				challenge(w, d)
				return
			}
			next.ServeHTTP(w, r.WithContext(WithGrant(r.Context(), grant)))
		})
	}
}

// bearerToken extracts the token. present reports whether any credential
// was offered; ok reports whether it is a single well-formed bearer token.
func bearerToken(r *http.Request) (token string, present, ok bool) {
	values := r.Header.Values("Authorization")
	if r.URL != nil && r.URL.Query().Has("access_token") {
		return "", true, false
	}
	if len(values) == 0 {
		return "", false, false
	}
	if len(values) != 1 {
		return "", true, false
	}
	scheme, token, found := strings.Cut(values[0], " ")
	if !found || !strings.EqualFold(scheme, "Bearer") || !token68(token) {
		return "", true, false
	}
	return token, true, true
}

// token68 reports whether s matches the RFC 7235 token68 syntax.
func token68(s string) bool {
	body := strings.TrimRight(s, "=")
	if body == "" {
		return false
	}
	for _, c := range []byte(body) {
		alnum := c >= 'A' && c <= 'Z' || c >= 'a' && c <= 'z' || c >= '0' && c <= '9'
		if !alnum && strings.IndexByte("-._~+/", c) < 0 {
			return false
		}
	}
	return true
}

func challenge(w http.ResponseWriter, d Decision) {
	h := w.Header()
	if d.WWWAuthenticate != "" {
		h.Set("WWW-Authenticate", d.WWWAuthenticate)
	}
	h.Set("Cache-Control", "no-store")
	w.WriteHeader(d.Status)
}

// MetadataHandler validates meta and returns a handler that serves it as
// application/json for GET and HEAD at the RFC 9728 well-known path derived
// from meta.Resource (see [MetadataPath]). Other paths yield 404 and other
// methods 405.
func MetadataHandler(meta ProtectedResourceMetadata) (http.Handler, error) {
	if err := meta.Validate(); err != nil {
		return nil, err
	}
	path, err := MetadataPath(meta.Resource)
	if err != nil {
		return nil, ErrInvalidMetadata
	}
	body, err := json.Marshal(meta)
	if err != nil {
		return nil, ErrInvalidMetadata
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.EscapedPath() != path {
			http.NotFound(w, r)
			return
		}
		if r.Method != http.MethodGet && r.Method != http.MethodHead {
			w.Header().Set("Allow", "GET, HEAD")
			w.WriteHeader(http.StatusMethodNotAllowed)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusOK)
		if r.Method == http.MethodGet {
			_, _ = w.Write(body)
		}
	}), nil
}

package security_test

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/dravengarden/blitz-mcp/sdk/go/security"
)

// testToken is a synthetic opaque credential built at runtime.
var testToken = strings.Repeat("t", 8) + "-" + "synthetic"

func protected(t *testing.T, scopes ...string) http.Handler {
	t.Helper()
	policy, err := security.NewPolicy(resource, metadataURL, "notes:read")
	if err != nil {
		t.Fatal(err)
	}
	verifier := security.TokenVerifierFunc(func(_ context.Context, token string, r *http.Request) (security.Grant, error) {
		if r == nil || token != testToken {
			return security.Grant{}, errors.New("rejected")
		}
		return security.Grant{Verified: true, Audiences: []string{resource}, Scopes: scopes, Subject: "user-1"}, nil
	})
	return security.RequireBearer(policy, verifier)(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		g, ok := security.GrantFromContext(r.Context())
		if !ok {
			w.WriteHeader(http.StatusInternalServerError)
			return
		}
		_, _ = w.Write([]byte(g.Subject))
	}))
}

func serve(h http.Handler, method, target string, headers ...string) *httptest.ResponseRecorder {
	r := httptest.NewRequest(method, target, nil)
	for i := 0; i+1 < len(headers); i += 2 {
		r.Header.Add(headers[i], headers[i+1])
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w
}

func TestRequireBearer(t *testing.T) {
	h := protected(t, "notes:read")
	invalid := `Bearer error="invalid_token", resource_metadata="` + metadataURL + `"`

	w := serve(h, http.MethodPost, "/mcp")
	if w.Code != 401 || w.Header().Get("WWW-Authenticate") != `Bearer resource_metadata="`+metadataURL+`"` || w.Body.Len() != 0 {
		t.Fatalf("missing token: %d %q %q", w.Code, w.Header().Get("WWW-Authenticate"), w.Body.String())
	}
	for name, headers := range map[string][]string{
		"wrong token":    {"Authorization", "Bearer other"},
		"wrong scheme":   {"Authorization", "Basic " + testToken},
		"no token":       {"Authorization", "Bearer "},
		"two tokens":     {"Authorization", "Bearer " + testToken + " extra"},
		"double space":   {"Authorization", "Bearer  " + testToken},
		"two headers":    {"Authorization", "Bearer " + testToken, "Authorization", "Bearer " + testToken},
		"invalid char":   {"Authorization", "Bearer a\"b"},
		"only padding":   {"Authorization", "Bearer ==="},
		"scheme no data": {"Authorization", "Bearer"},
	} {
		w := serve(h, http.MethodPost, "/mcp", headers...)
		if w.Code != 401 || w.Header().Get("WWW-Authenticate") != invalid || w.Body.Len() != 0 {
			t.Errorf("%s: %d %q", name, w.Code, w.Header().Get("WWW-Authenticate"))
		}
		if strings.Contains(w.Header().Get("WWW-Authenticate"), testToken) {
			t.Errorf("%s: challenge leaks the token", name)
		}
	}
	w = serve(h, http.MethodPost, "/mcp?access_token="+testToken, "Authorization", "Bearer "+testToken)
	if w.Code != 401 || w.Header().Get("WWW-Authenticate") != invalid {
		t.Fatalf("query token: %d", w.Code)
	}
	w = serve(h, http.MethodPost, "/mcp", "Authorization", "bEaReR "+testToken)
	if w.Code != 200 || w.Body.String() != "user-1" {
		t.Fatalf("success: %d %q", w.Code, w.Body.String())
	}

	w = serve(protected(t, "notes:write"), http.MethodPost, "/mcp", "Authorization", "Bearer "+testToken)
	want := `Bearer error="insufficient_scope", scope="notes:read", resource_metadata="` + metadataURL + `"`
	if w.Code != 403 || w.Header().Get("WWW-Authenticate") != want || w.Body.Len() != 0 {
		t.Fatalf("step-up: %d %q", w.Code, w.Header().Get("WWW-Authenticate"))
	}
}

func TestRequireBearerPanicsOnMisconfiguration(t *testing.T) {
	for name, f := range map[string]func(){
		"invalid policy": func() {
			security.RequireBearer(security.Policy{Resource: resource, ResourceMetadata: `bad"`}, security.TokenVerifierFunc(nil))
		},
		"nil verifier": func() {
			security.RequireBearer(security.Policy{Resource: resource, ResourceMetadata: metadataURL}, nil)
		},
	} {
		func() {
			defer func() {
				if recover() == nil {
					t.Errorf("%s: expected panic", name)
				}
			}()
			f()
		}()
	}
}

func TestGrantContext(t *testing.T) {
	if _, ok := security.GrantFromContext(context.Background()); ok {
		t.Fatal("empty context has no grant")
	}
	g, ok := security.GrantFromContext(security.WithGrant(context.Background(), security.Grant{Subject: "s"}))
	if !ok || g.Subject != "s" {
		t.Fatal("grant not attached")
	}
}

func TestMetadataHandler(t *testing.T) {
	meta := security.ProtectedResourceMetadata{Resource: resource, AuthorizationServers: []string{"https://auth.example.test"}, ScopesSupported: []string{"notes:read"}}
	h, err := security.MetadataHandler(meta)
	if err != nil {
		t.Fatal(err)
	}
	w := serve(h, http.MethodGet, "/.well-known/oauth-protected-resource/mcp")
	if w.Code != 200 || w.Header().Get("Content-Type") != "application/json" {
		t.Fatalf("GET: %d %q", w.Code, w.Header().Get("Content-Type"))
	}
	var got security.ProtectedResourceMetadata
	if err := json.Unmarshal(w.Body.Bytes(), &got); err != nil || got.Resource != resource || got.AuthorizationServers[0] != "https://auth.example.test" {
		t.Fatalf("body %s: %v", w.Body.String(), err)
	}
	if strings.Contains(w.Body.String(), "bearer_methods_supported") {
		t.Fatal("unset optional members must be omitted")
	}
	if w := serve(h, http.MethodHead, "/.well-known/oauth-protected-resource/mcp"); w.Code != 200 || w.Body.Len() != 0 {
		t.Fatalf("HEAD: %d", w.Code)
	}
	if w := serve(h, http.MethodPost, "/.well-known/oauth-protected-resource/mcp"); w.Code != 405 || w.Header().Get("Allow") != "GET, HEAD" {
		t.Fatalf("POST: %d", w.Code)
	}
	if w := serve(h, http.MethodGet, "/.well-known/oauth-protected-resource"); w.Code != 404 {
		t.Fatalf("wrong path: %d", w.Code)
	}
	if _, err := security.MetadataHandler(security.ProtectedResourceMetadata{Resource: "http://example.test/mcp", AuthorizationServers: []string{"https://auth.example.test"}}); !errors.Is(err, security.ErrInvalidMetadata) {
		t.Fatalf("invalid metadata accepted: %v", err)
	}
	if _, err := security.MetadataHandler(security.ProtectedResourceMetadata{Resource: resource + "?q=1", AuthorizationServers: []string{"https://auth.example.test"}}); !errors.Is(err, security.ErrInvalidMetadata) {
		t.Fatalf("resource with query accepted: %v", err)
	}
}

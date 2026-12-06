package security_test

import (
	"errors"
	"testing"

	"github.com/dravengarden/blitz-mcp/sdk/go/security"
)

const (
	resource    = "https://example.test/mcp"
	metadataURL = "https://example.test/.well-known/oauth-protected-resource/mcp"
)

func TestProtectedResourceMetadataURL(t *testing.T) {
	cases := map[string]string{
		"https://example.test/mcp":       metadataURL,
		"https://example.test/":          "https://example.test/.well-known/oauth-protected-resource",
		"https://example.test":           "https://example.test/.well-known/oauth-protected-resource",
		"https://example.test:8443/a/b":  "https://example.test:8443/.well-known/oauth-protected-resource/a/b",
		"https://example.test/tenant/":   "https://example.test/.well-known/oauth-protected-resource/tenant/",
		"https://example.test/a%20b/mcp": "https://example.test/.well-known/oauth-protected-resource/a%20b/mcp",
	}
	for in, want := range cases {
		got, err := security.ProtectedResourceMetadataURL(in)
		if err != nil || got != want {
			t.Errorf("%s: got %q, %v; want %q", in, got, err, want)
		}
	}
	for _, in := range []string{"https://example.test/mcp?x=1", "https://example.test/mcp#f", "http://example.test/mcp", "example.test/mcp", "", "https://user@example.test/mcp", "https://example.test/a b"} {
		if _, err := security.ProtectedResourceMetadataURL(in); !errors.Is(err, security.ErrInvalidResource) {
			t.Errorf("%q: got %v; want invalid_resource", in, err)
		}
	}
	path, err := security.MetadataPath(resource)
	if err != nil || path != "/.well-known/oauth-protected-resource/mcp" {
		t.Fatalf("MetadataPath = %q, %v", path, err)
	}
}

func TestMetadataValidation(t *testing.T) {
	good := security.ProtectedResourceMetadata{Resource: resource, AuthorizationServers: []string{"https://auth.example.test"}, ScopesSupported: []string{"notes:read"}, BearerMethodsSupported: []string{"header"}}
	if err := good.Validate(); err != nil {
		t.Fatal(err)
	}
	bad := []security.ProtectedResourceMetadata{
		{Resource: "http://example.test/mcp", AuthorizationServers: []string{"https://auth.example.test"}},
		{Resource: resource + "#frag", AuthorizationServers: []string{"https://auth.example.test"}},
		{Resource: resource},
		{Resource: resource, AuthorizationServers: []string{"https://auth.example.test", "https://auth.example.test"}},
		{Resource: resource, AuthorizationServers: []string{"http://auth.example.test"}},
		{Resource: resource, AuthorizationServers: []string{"https://auth.example.test"}, ScopesSupported: []string{""}},
		{Resource: resource, AuthorizationServers: []string{"https://auth.example.test"}, BearerMethodsSupported: []string{"query"}},
	}
	for i, m := range bad {
		if err := m.Validate(); !errors.Is(err, security.ErrInvalidMetadata) {
			t.Errorf("case %d: got %v", i, err)
		}
	}
	for _, raw := range []string{`{"resource":"https://example.test/mcp","authorization_servers":["https://auth.example.test"],"scopes_supported":null}`, `{"resource":1}`, `[]`, `{} {}`} {
		if _, err := security.ParseProtectedResourceMetadata([]byte(raw)); !errors.Is(err, security.ErrInvalidMetadata) {
			t.Errorf("%s: got %v", raw, err)
		}
	}
	as := `{"issuer":"https://auth.example.test","authorization_endpoint":"https://auth.example.test/authorize","token_endpoint":"https://auth.example.test/token","code_challenge_methods_supported":["plain","S256"]}`
	if _, err := security.ParseAuthorizationServerMetadata([]byte(as)); err != nil {
		t.Fatal(err)
	}
	noPKCE := security.AuthorizationServerMetadata{Issuer: "https://auth.example.test", AuthorizationEndpoint: "https://auth.example.test/a", TokenEndpoint: "https://auth.example.test/t", CodeChallengeMethodsSupported: []string{"plain"}}
	if err := noPKCE.Validate(); !errors.Is(err, security.ErrInvalidMetadata) {
		t.Fatalf("PKCE S256 must be mandatory: %v", err)
	}
}

func TestAuthorize(t *testing.T) {
	policy, err := security.NewPolicy(resource, metadataURL, "notes:write", "notes:read", "notes:read")
	if err != nil {
		t.Fatal(err)
	}
	grant := security.Grant{Verified: true, Audiences: []string{resource}, Scopes: []string{"notes:read", "notes:write"}}
	if d := security.Authorize(policy, grant); !d.Allowed() || d.Error != "" || d.WWWAuthenticate != "" {
		t.Fatalf("expected success, got %+v", d)
	}
	invalid := `Bearer error="invalid_token", resource_metadata="` + metadataURL + `"`
	for _, g := range []security.Grant{{Audiences: []string{resource}, Scopes: grant.Scopes}, {Verified: true, Audiences: []string{resource + "/"}, Scopes: grant.Scopes}} {
		if d := security.Authorize(policy, g); d.Status != 401 || d.Error != "invalid_token" || d.WWWAuthenticate != invalid {
			t.Errorf("got %+v", d)
		}
	}
	grant.Scopes = []string{"notes:read"}
	d := security.Authorize(policy, grant)
	want := `Bearer error="insufficient_scope", scope="notes:read notes:write", resource_metadata="` + metadataURL + `"`
	if d.Status != 403 || d.Error != "insufficient_scope" || d.WWWAuthenticate != want {
		t.Fatalf("got %+v", d)
	}
	if d := security.MissingTokenChallenge(policy); d.Status != 401 || d.Error != "" || d.WWWAuthenticate != `Bearer resource_metadata="`+metadataURL+`"` {
		t.Fatalf("got %+v", d)
	}
	for _, p := range []security.Policy{{Resource: resource, ResourceMetadata: `https://example.test/"x`}, {Resource: resource + "\\", ResourceMetadata: metadataURL}, {Resource: resource, ResourceMetadata: metadataURL, RequiredScopes: []string{"a\nb"}}, {Resource: resource, ResourceMetadata: metadataURL, RequiredScopes: []string{"a b"}}, {ResourceMetadata: metadataURL}} {
		if err := p.Validate(); !errors.Is(err, security.ErrInvalidPolicy) {
			t.Errorf("%+v: got %v", p, err)
		}
	}
}

func TestValidateIssuer(t *testing.T) {
	if !security.ValidateIssuer("https://auth.example.test", "https://auth.example.test") {
		t.Fatal("exact issuer must match")
	}
	for _, iss := range []string{"", "https://auth.example.test/", "https://other-auth.example.test"} {
		if security.ValidateIssuer("https://auth.example.test", iss) {
			t.Errorf("%q must not match", iss)
		}
	}
	if security.ValidateIssuer("", "") {
		t.Fatal("absent issuer must not match")
	}
}

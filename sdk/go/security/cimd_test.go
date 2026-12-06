package security_test

import (
	"errors"
	"testing"

	"github.com/dravengarden/blitz-mcp/sdk/go/experimental/v20270330"
	"github.com/dravengarden/blitz-mcp/sdk/go/security"
)

const clientID = "https://client.example.test/metadata.json"

func cimdFetch(draft string) security.CIMDFetch {
	return security.CIMDFetch{
		Draft: draft,
		Document: map[string]any{
			"client_id":                  clientID,
			"client_name":                "Sample client",
			"redirect_uris":              []any{"https://client.example.test/callback"},
			"token_endpoint_auth_method": "none",
		},
		RequestedID: clientID,
		FetchedID:   clientID,
		Status:      200,
	}
}

func TestCheckCIMD(t *testing.T) {
	if err := security.CheckCIMD(cimdFetch("00"), security.CIMDOptions{}); err != nil {
		t.Fatal(err)
	}
	cases := []struct {
		name string
		edit func(*security.CIMDFetch)
		want error
	}{
		{"draft", func(f *security.CIMDFetch) { f.Draft = "03" }, security.ErrUnsupportedDraft},
		{"no document", func(f *security.CIMDFetch) { f.Document = nil }, security.ErrInvalidDocument},
		{"http client id", func(f *security.CIMDFetch) { f.Document["client_id"] = "http://client.example.test/m" }, security.ErrInvalidDocument},
		{"no path", func(f *security.CIMDFetch) { f.Document["client_id"] = "https://client.example.test" }, security.ErrInvalidDocument},
		{"userinfo", func(f *security.CIMDFetch) { f.Document["client_id"] = "https://u@client.example.test/m" }, security.ErrInvalidDocument},
		{"fragment", func(f *security.CIMDFetch) { f.Document["client_id"] = clientID + "#f" }, security.ErrInvalidDocument},
		{"dot segment", func(f *security.CIMDFetch) { f.Document["client_id"] = "https://client.example.test/a/../m" }, security.ErrInvalidDocument},
		{"encoded dot segment", func(f *security.CIMDFetch) { f.Document["client_id"] = "https://client.example.test/a/%2E%2E/m" }, security.ErrInvalidDocument},
		{"empty name", func(f *security.CIMDFetch) { f.Document["client_name"] = "" }, security.ErrInvalidDocument},
		{"no redirects", func(f *security.CIMDFetch) { f.Document["redirect_uris"] = []any{} }, security.ErrInvalidDocument},
		{"duplicate redirects", func(f *security.CIMDFetch) {
			f.Document["redirect_uris"] = []any{"https://client.example.test/cb", "https://client.example.test/cb"}
		}, security.ErrInvalidDocument},
		{"relative redirect", func(f *security.CIMDFetch) { f.Document["redirect_uris"] = []any{"/cb"} }, security.ErrInvalidDocument},
		{"auth method", func(f *security.CIMDFetch) { f.Document["token_endpoint_auth_method"] = "client_secret_basic" }, security.ErrInvalidDocument},
		{"client secret", func(f *security.CIMDFetch) { f.Document["client_secret"] = "x" }, security.ErrInvalidDocument},
		{"secret expiry", func(f *security.CIMDFetch) { f.Document["client_secret_expires_at"] = 0 }, security.ErrInvalidDocument},
		{"http logo", func(f *security.CIMDFetch) { f.Document["logo_uri"] = "http://client.example.test/logo.png" }, security.ErrInvalidDocument},
		{"methods supported", func(f *security.CIMDFetch) {
			f.Document["token_endpoint_auth_methods_supported"] = []any{"none", "none"}
		}, security.ErrInvalidDocument},
		{"requested", func(f *security.CIMDFetch) { f.RequestedID = "https://client.example.test:443/metadata.json" }, security.ErrIdentifierMismatch},
		{"fetched", func(f *security.CIMDFetch) { f.FetchedID = "https://CLIENT.example.test/metadata.json" }, security.ErrIdentifierMismatch},
		{"status", func(f *security.CIMDFetch) { f.Status = 404 }, security.ErrInvalidFetch},
		{"redirected", func(f *security.CIMDFetch) { f.Redirected = true }, security.ErrInvalidFetch},
	}
	for _, c := range cases {
		f := cimdFetch("00")
		c.edit(&f)
		if err := security.CheckCIMD(f, security.CIMDOptions{}); !errors.Is(err, c.want) {
			t.Errorf("%s: got %v; want %v", c.name, err, c.want)
		}
	}
	extended := cimdFetch("00")
	extended.Document["client_uri"] = "https://client.example.test/"
	extended.Document["token_endpoint_auth_methods_supported"] = []any{"none", "private_key_jwt"}
	extended.Document["software_id"] = "sample"
	if err := security.CheckCIMD(extended, security.CIMDOptions{}); err != nil {
		t.Fatalf("optional and unknown members are allowed: %v", err)
	}
}

// draft03 adapts the experimental checker; only callers that opt in import it.
func draft03(f security.CIMDFetch) error {
	id, _ := f.Document["client_id"].(string)
	return v20270330.CheckCIMD(f.Draft, id, f.RequestedID, f.FetchedID, f.Status, f.Redirected)
}

func TestCheckCIMDPreviewOptIn(t *testing.T) {
	opts := security.CIMDOptions{PreviewValidators: map[string]security.CIMDValidator{"03": draft03}}
	if err := security.CheckCIMD(cimdFetch("03"), opts); err != nil {
		t.Fatalf("opted-in draft-03: %v", err)
	}
	f := cimdFetch("03")
	f.Redirected = true
	if err := security.CheckCIMD(f, opts); err == nil || err.Error() != "invalid_fetch" {
		t.Fatalf("preview validator must be delegated to: %v", err)
	}
	if err := security.CheckCIMD(cimdFetch("01"), opts); !errors.Is(err, security.ErrUnsupportedDraft) {
		t.Fatalf("other drafts stay unsupported: %v", err)
	}
	if err := security.CheckCIMD(cimdFetch("03"), security.CIMDOptions{PreviewValidators: map[string]security.CIMDValidator{"03": nil}}); !errors.Is(err, security.ErrUnsupportedDraft) {
		t.Fatalf("nil validator is not an opt-in: %v", err)
	}
	stable := security.CIMDOptions{PreviewValidators: map[string]security.CIMDValidator{"00": func(security.CIMDFetch) error { return nil }}}
	bad := cimdFetch("00")
	bad.Status = 500
	if err := security.CheckCIMD(bad, stable); !errors.Is(err, security.ErrInvalidFetch) {
		t.Fatalf("the stable draft is never delegated: %v", err)
	}
}

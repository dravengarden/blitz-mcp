package security

import (
	"net/url"
	"regexp"
	"strings"
)

// CIMDStableDraft is the only client ID metadata document draft accepted
// without an explicit preview validator.
const CIMDStableDraft = "00"

// CIMDFetch is the decoded outcome of fetching a client ID metadata
// document. No network access is performed by this package.
type CIMDFetch struct {
	// Draft is the CIMD draft identifier, for example "00".
	Draft string `json:"draft"`
	// Document is the decoded JSON metadata document.
	Document map[string]any `json:"document"`
	// RequestedID is the client_id the authorization request presented.
	RequestedID string `json:"requestedId"`
	// FetchedID is the URL that was actually fetched.
	FetchedID string `json:"fetchedId"`
	// Status is the HTTP status of the fetch.
	Status int `json:"status"`
	// Redirected reports whether the fetch followed a redirect.
	Redirected bool `json:"redirected"`
}

// CIMDValidator checks a fetch for a non-stable draft. Callers opt into a
// draft by passing a validator, such as an adapter around the experimental
// package's CheckCIMD; this package never imports it.
type CIMDValidator func(fetch CIMDFetch) error

// CIMDOptions configures [CheckCIMD].
type CIMDOptions struct {
	// PreviewValidators maps a non-stable draft identifier to the validator
	// that handles it wholesale. Nil or missing entries are unsupported.
	PreviewValidators map[string]CIMDValidator
}

var cimdClientID = regexp.MustCompile(`^https://[^/@?#\s]+/[^?#\s]*(?:\?[^#\s]*)?$`)

var cimdAuthMethods = map[string]bool{"none": true, "private_key_jwt": true}

// CheckCIMD validates a client ID metadata document fetch. Drafts other than
// "00" yield [ErrUnsupportedDraft] unless opts supplies a preview validator
// for them. The stable checks, in order, yield [ErrInvalidDocument] (schema
// or dot path segments), [ErrIdentifierMismatch] (exact comparison without
// normalization), and [ErrInvalidFetch] (non-200 or redirected).
func CheckCIMD(fetch CIMDFetch, opts CIMDOptions) error {
	if fetch.Draft != CIMDStableDraft {
		if v := opts.PreviewValidators[fetch.Draft]; v != nil {
			return v(fetch)
		}
		return ErrUnsupportedDraft
	}
	if err := ValidateCIMDDocument(fetch.Document); err != nil {
		return err
	}
	clientID, _ := fetch.Document["client_id"].(string)
	u, err := url.Parse(clientID)
	if err != nil {
		return ErrInvalidDocument
	}
	for _, segment := range strings.Split(u.Path, "/") {
		if segment == "." || segment == ".." {
			return ErrInvalidDocument
		}
	}
	if fetch.RequestedID != clientID || fetch.FetchedID != clientID {
		return ErrIdentifierMismatch
	}
	if fetch.Status != 200 || fetch.Redirected {
		return ErrInvalidFetch
	}
	return nil
}

// ValidateCIMDDocument checks a decoded document against the CIMD draft-00
// profile and returns [ErrInvalidDocument] on failure. Unknown members are
// permitted; client_secret and client_secret_expires_at are forbidden.
func ValidateCIMDDocument(doc map[string]any) error {
	if doc == nil {
		return ErrInvalidDocument
	}
	clientID, ok := doc["client_id"].(string)
	if !ok || !cimdClientID.MatchString(clientID) || !isURI(clientID) {
		return ErrInvalidDocument
	}
	if name, ok := doc["client_name"].(string); !ok || name == "" {
		return ErrInvalidDocument
	}
	redirects, ok := doc["redirect_uris"].([]any)
	if !ok || len(redirects) == 0 {
		return ErrInvalidDocument
	}
	seen := map[string]bool{}
	for _, raw := range redirects {
		s, ok := raw.(string)
		if !ok || !isURI(s) || seen[s] {
			return ErrInvalidDocument
		}
		seen[s] = true
	}
	if m, present := doc["token_endpoint_auth_method"]; present {
		if s, ok := m.(string); !ok || !cimdAuthMethods[s] {
			return ErrInvalidDocument
		}
	}
	for _, key := range []string{"client_uri", "logo_uri", "jwks_uri"} {
		if v, present := doc[key]; present {
			if s, ok := v.(string); !ok || !httpsURI(s, true) {
				return ErrInvalidDocument
			}
		}
	}
	for _, key := range []string{"client_secret", "client_secret_expires_at"} {
		if _, present := doc[key]; present {
			return ErrInvalidDocument
		}
	}
	if v, present := doc["token_endpoint_auth_methods_supported"]; present {
		methods, ok := v.([]any)
		if !ok {
			return ErrInvalidDocument
		}
		seen := map[string]bool{}
		for _, raw := range methods {
			s, ok := raw.(string)
			if !ok || !cimdAuthMethods[s] || seen[s] {
				return ErrInvalidDocument
			}
			seen[s] = true
		}
	}
	return nil
}

package security

import (
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"net/url"
	"slices"
	"sort"
	"strings"
	"time"
	"unicode"
)

// OAuth constants.
const (
	// ProtectedResourceMetadataPath is the RFC 9728 well-known path prefix.
	ProtectedResourceMetadataPath = "/.well-known/oauth-protected-resource"
	// TokenExchangeGrantType is the RFC 8693 grant type.
	TokenExchangeGrantType = "urn:ietf:params:oauth:grant-type:token-exchange"
	// AccessTokenType is the RFC 8693 access token type URN.
	AccessTokenType = "urn:ietf:params:oauth:token-type:access_token"
	// RefreshTokenType is the RFC 8693 refresh token type URN.
	RefreshTokenType = "urn:ietf:params:oauth:token-type:refresh_token"
	// IDTokenType is the RFC 8693 ID token type URN.
	IDTokenType = "urn:ietf:params:oauth:token-type:id_token"
	// JWTTokenType is the RFC 8693 JWT token type URN.
	JWTTokenType = "urn:ietf:params:oauth:token-type:jwt"
)

// ProtectedResourceMetadata is the decoded RFC 9728 protected resource
// metadata document.
type ProtectedResourceMetadata struct {
	// Resource is the absolute https resource identifier.
	Resource string `json:"resource"`
	// AuthorizationServers lists the issuer identifiers of trusted
	// authorization servers.
	AuthorizationServers []string `json:"authorization_servers"`
	// ScopesSupported optionally lists the scopes used by the resource.
	ScopesSupported []string `json:"scopes_supported,omitempty"`
	// BearerMethodsSupported optionally lists bearer methods; only
	// "header" is permitted.
	BearerMethodsSupported []string `json:"bearer_methods_supported,omitempty"`
}

// Validate checks the metadata and returns [ErrInvalidMetadata] on failure.
func (m ProtectedResourceMetadata) Validate() error {
	if !httpsURI(m.Resource, false) || len(m.AuthorizationServers) == 0 || !unique(m.AuthorizationServers) || !unique(m.ScopesSupported) || !unique(m.BearerMethodsSupported) {
		return ErrInvalidMetadata
	}
	for _, s := range m.AuthorizationServers {
		if !httpsURI(s, true) {
			return ErrInvalidMetadata
		}
	}
	for _, s := range m.ScopesSupported {
		if s == "" {
			return ErrInvalidMetadata
		}
	}
	for _, s := range m.BearerMethodsSupported {
		if s != "header" {
			return ErrInvalidMetadata
		}
	}
	return nil
}

// ParseProtectedResourceMetadata decodes and validates a JSON metadata
// document. Malformed JSON, wrong member types, and null members are
// rejected with [ErrInvalidMetadata].
func ParseProtectedResourceMetadata(data []byte) (ProtectedResourceMetadata, error) {
	var m ProtectedResourceMetadata
	if decodeObject(data, &m) != nil {
		return ProtectedResourceMetadata{}, ErrInvalidMetadata
	}
	if err := m.Validate(); err != nil {
		return ProtectedResourceMetadata{}, err
	}
	return m, nil
}

// AuthorizationServerMetadata is the subset of RFC 8414 authorization server
// metadata that an MCP client relies on.
type AuthorizationServerMetadata struct {
	// Issuer is the https issuer identifier.
	Issuer string `json:"issuer"`
	// AuthorizationEndpoint is the https authorization endpoint.
	AuthorizationEndpoint string `json:"authorization_endpoint"`
	// TokenEndpoint is the https token endpoint.
	TokenEndpoint string `json:"token_endpoint"`
	// ClientIDMetadataDocumentSupported advertises CIMD support when set.
	ClientIDMetadataDocumentSupported *bool `json:"client_id_metadata_document_supported,omitempty"`
	// CodeChallengeMethodsSupported must contain "S256" (PKCE is mandatory).
	CodeChallengeMethodsSupported []string `json:"code_challenge_methods_supported"`
}

// Validate checks the metadata and returns [ErrInvalidMetadata] on failure.
func (m AuthorizationServerMetadata) Validate() error {
	if !httpsURI(m.Issuer, true) || !httpsURI(m.AuthorizationEndpoint, true) || !httpsURI(m.TokenEndpoint, true) || !slices.Contains(m.CodeChallengeMethodsSupported, "S256") {
		return ErrInvalidMetadata
	}
	return nil
}

// ParseAuthorizationServerMetadata decodes and validates a JSON metadata
// document, returning [ErrInvalidMetadata] on failure.
func ParseAuthorizationServerMetadata(data []byte) (AuthorizationServerMetadata, error) {
	var m AuthorizationServerMetadata
	if decodeObject(data, &m) != nil {
		return AuthorizationServerMetadata{}, ErrInvalidMetadata
	}
	if err := m.Validate(); err != nil {
		return AuthorizationServerMetadata{}, err
	}
	return m, nil
}

// ProtectedResourceMetadataURL derives the RFC 9728 metadata URL of a
// resource by inserting the well-known path between the authority and the
// resource path. Resources with a query or fragment, or that are not
// absolute https URIs, are rejected with [ErrInvalidResource].
func ProtectedResourceMetadataURL(resource string) (string, error) {
	u, err := resourceURL(resource)
	if err != nil {
		return "", err
	}
	return "https://" + u.Host + metadataPath(u), nil
}

// MetadataPath returns the request path at which the protected resource
// metadata of resource is served, for mounting [MetadataHandler].
func MetadataPath(resource string) (string, error) {
	u, err := resourceURL(resource)
	if err != nil {
		return "", err
	}
	return metadataPath(u), nil
}

func resourceURL(resource string) (*url.URL, error) {
	if !httpsURI(resource, false) || strings.ContainsAny(resource, "?#") {
		return nil, ErrInvalidResource
	}
	u, err := url.Parse(resource)
	if err != nil || u.User != nil {
		return nil, ErrInvalidResource
	}
	return u, nil
}

func metadataPath(u *url.URL) string {
	p := u.EscapedPath()
	if p == "/" {
		p = ""
	}
	return ProtectedResourceMetadataPath + p
}

// ValidateIssuer implements the RFC 9207 authorization response issuer
// check: iss must exactly equal the expected issuer. An empty iss (absent
// parameter) never matches.
func ValidateIssuer(expectedIssuer, iss string) bool {
	return iss != "" && iss == expectedIssuer
}

// Policy describes what a protected MCP endpoint requires of a token.
type Policy struct {
	// Resource is the RFC 8707 resource indicator the token audience must
	// contain exactly.
	Resource string `json:"resource"`
	// ResourceMetadata is the protected resource metadata URL advertised
	// in challenges.
	ResourceMetadata string `json:"resourceMetadata"`
	// RequiredScopes lists scopes the token must carry.
	RequiredScopes []string `json:"requiredScopes"`
}

// NewPolicy builds and validates a [Policy].
func NewPolicy(resource, resourceMetadata string, requiredScopes ...string) (Policy, error) {
	p := Policy{Resource: resource, ResourceMetadata: resourceMetadata, RequiredScopes: slices.Clone(requiredScopes)}
	if err := p.Validate(); err != nil {
		return Policy{}, err
	}
	return p, nil
}

// Validate rejects with [ErrInvalidPolicy] empty values and values that
// cannot be placed in a quoted WWW-Authenticate parameter (quotes,
// backslashes, control characters, or whitespace inside a scope).
func (p Policy) Validate() error {
	if !headerSafe(p.Resource) || !headerSafe(p.ResourceMetadata) {
		return ErrInvalidPolicy
	}
	for _, s := range p.RequiredScopes {
		if !headerSafe(s) || strings.ContainsFunc(s, unicode.IsSpace) {
			return ErrInvalidPolicy
		}
	}
	return nil
}

func headerSafe(s string) bool {
	return s != "" && !strings.ContainsFunc(s, func(r rune) bool { return r == '"' || r == '\\' || unicode.IsControl(r) })
}

// Grant is the outcome of a trusted token verification hook. Only Verified,
// Audiences, and Scopes are used by [Authorize]; the remaining fields are
// carried for the application.
type Grant struct {
	// Verified reports that the hook authenticated the token.
	Verified bool `json:"verified"`
	// Audiences lists the token audiences (RFC 8707 resource indicators).
	Audiences []string `json:"audiences"`
	// Scopes lists the granted scopes.
	Scopes []string `json:"scopes"`
	// Issuer is the token issuer, when known.
	Issuer string `json:"issuer,omitempty"`
	// Subject is the token subject, when known.
	Subject string `json:"subject,omitempty"`
	// ExpiresAt is the token expiry, when known.
	ExpiresAt time.Time `json:"expiresAt,omitzero"`
	// ConfirmationJKT is the DPoP key thumbprint (cnf.jkt), when bound.
	ConfirmationJKT string `json:"confirmationJkt,omitempty"`
}

// Decision is the outcome of an authorization check.
type Decision struct {
	// Status is the HTTP status: 200, 401, or 403.
	Status int `json:"status"`
	// Error is the RFC 6750 error code, when any.
	Error string `json:"error,omitempty"`
	// WWWAuthenticate is the challenge header value, when any.
	WWWAuthenticate string `json:"wwwAuthenticate,omitempty"`
}

// Allowed reports whether the decision permits the request.
func (d Decision) Allowed() bool { return d.Status == 200 }

// Authorize decides whether a verified grant satisfies the policy. An
// unverified grant or one whose audiences do not contain the policy
// resource exactly yields 401 invalid_token; missing scopes yield a 403
// insufficient_scope step-up challenge listing the sorted required scopes.
func Authorize(policy Policy, grant Grant) Decision {
	if !grant.Verified || !slices.Contains(grant.Audiences, policy.Resource) {
		return Decision{Status: 401, Error: "invalid_token", WWWAuthenticate: `Bearer error="invalid_token", resource_metadata="` + policy.ResourceMetadata + `"`}
	}
	required := slices.Clone(policy.RequiredScopes)
	sort.Strings(required)
	required = slices.Compact(required)
	for _, s := range required {
		if !slices.Contains(grant.Scopes, s) {
			return Decision{Status: 403, Error: "insufficient_scope", WWWAuthenticate: `Bearer error="insufficient_scope", scope="` + strings.Join(required, " ") + `", resource_metadata="` + policy.ResourceMetadata + `"`}
		}
	}
	return Decision{Status: 200}
}

// MissingTokenChallenge is the 401 decision for a request without
// credentials; it carries no error code.
func MissingTokenChallenge(policy Policy) Decision {
	return Decision{Status: 401, WWWAuthenticate: `Bearer resource_metadata="` + policy.ResourceMetadata + `"`}
}

// httpsURI reports whether s is an absolute https URI with a host and no
// whitespace or control characters. A fragment is permitted only when
// allowFragment is set.
func httpsURI(s string, allowFragment bool) bool {
	if !strings.HasPrefix(s, "https://") || !isURI(s) {
		return false
	}
	u, err := url.Parse(s)
	if err != nil || u.Host == "" {
		return false
	}
	return allowFragment || !strings.Contains(s, "#")
}

// isURI reports whether s is an absolute URI without whitespace or control
// characters.
func isURI(s string) bool {
	if strings.ContainsFunc(s, func(r rune) bool { return unicode.IsSpace(r) || unicode.IsControl(r) }) {
		return false
	}
	u, err := url.Parse(s)
	return err == nil && u.IsAbs()
}

func unique(items []string) bool {
	seen := make(map[string]struct{}, len(items))
	for _, s := range items {
		if _, ok := seen[s]; ok {
			return false
		}
		seen[s] = struct{}{}
	}
	return true
}

// decodeObject decodes a single JSON object into v after rejecting null
// members, which would otherwise be silently treated as absent.
func decodeObject(data []byte, v any) error {
	raw, err := rawObject(data)
	if err != nil {
		return err
	}
	for _, m := range raw {
		if m == nil {
			return errInvalidJSON
		}
	}
	return json.Unmarshal(data, v)
}

var errInvalidJSON = errors.New("invalid_json")

// rawObject decodes exactly one JSON object, preserving numbers.
func rawObject(data []byte) (map[string]any, error) {
	d := json.NewDecoder(bytes.NewReader(data))
	d.UseNumber()
	var v any
	if err := d.Decode(&v); err != nil {
		return nil, errInvalidJSON
	}
	if _, err := d.Token(); !errors.Is(err, io.EOF) {
		return nil, errInvalidJSON
	}
	m, ok := v.(map[string]any)
	if !ok {
		return nil, errInvalidJSON
	}
	return m, nil
}

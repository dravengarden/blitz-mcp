package security

import (
	"context"
	"encoding/json"
	"net/url"
	"slices"
	"strings"
	"unicode"
)

// TokenExchangeRequest is an RFC 8693 token exchange request.
type TokenExchangeRequest struct {
	// SubjectToken is the token being exchanged. Required.
	SubjectToken string
	// SubjectTokenType is the token type URN of SubjectToken. Required.
	SubjectTokenType string
	// Resource is an optional absolute https target resource (RFC 8707).
	Resource string
	// Audience is an optional logical target audience.
	Audience string
	// Scopes are optional requested scopes.
	Scopes []string
	// RequestedTokenType is an optional token type URN.
	RequestedTokenType string
	// ActorToken is an optional delegation actor token.
	ActorToken string
	// ActorTokenType is the token type URN of ActorToken; required exactly
	// when ActorToken is set.
	ActorTokenType string
}

// FormPair is one application/x-www-form-urlencoded parameter.
type FormPair struct {
	// Name is the parameter name.
	Name string
	// Value is the parameter value.
	Value string
}

// Form is an ordered list of form parameters.
type Form []FormPair

// Encode renders the form as application/x-www-form-urlencoded in order.
func (f Form) Encode() string {
	var b strings.Builder
	for i, p := range f {
		if i > 0 {
			b.WriteByte('&')
		}
		b.WriteString(url.QueryEscape(p.Name))
		b.WriteByte('=')
		b.WriteString(url.QueryEscape(p.Value))
	}
	return b.String()
}

// Validate checks the request and returns [ErrInvalidTokenExchange] on
// failure: the subject token and type are required, token types are URNs,
// the resource is an absolute https URI without fragment, scopes are
// non-empty without whitespace, and the actor token and its type are given
// together.
func (r TokenExchangeRequest) Validate() error {
	if r.SubjectToken == "" || !tokenTypeURN(r.SubjectTokenType) {
		return ErrInvalidTokenExchange
	}
	if r.Resource != "" && !httpsURI(r.Resource, false) {
		return ErrInvalidTokenExchange
	}
	if r.RequestedTokenType != "" && !tokenTypeURN(r.RequestedTokenType) {
		return ErrInvalidTokenExchange
	}
	if (r.ActorToken == "") != (r.ActorTokenType == "") || r.ActorTokenType != "" && !tokenTypeURN(r.ActorTokenType) {
		return ErrInvalidTokenExchange
	}
	for _, s := range r.Scopes {
		if s == "" || strings.ContainsFunc(s, unicode.IsSpace) {
			return ErrInvalidTokenExchange
		}
	}
	return nil
}

func tokenTypeURN(s string) bool {
	return len(s) > len("urn:") && strings.HasPrefix(s, "urn:") && !strings.ContainsFunc(s, func(r rune) bool { return unicode.IsSpace(r) || unicode.IsControl(r) })
}

// TokenExchangeForm validates the request and returns its ordered form:
// grant_type, subject_token, subject_token_type, then, when present,
// resource, audience, scope (sorted, unique, space-joined),
// requested_token_type, actor_token, and actor_token_type.
func TokenExchangeForm(r TokenExchangeRequest) (Form, error) {
	if err := r.Validate(); err != nil {
		return nil, err
	}
	f := Form{{"grant_type", TokenExchangeGrantType}, {"subject_token", r.SubjectToken}, {"subject_token_type", r.SubjectTokenType}}
	add := func(name, value string) {
		if value != "" {
			f = append(f, FormPair{name, value})
		}
	}
	add("resource", r.Resource)
	add("audience", r.Audience)
	scopes := slices.Clone(r.Scopes)
	slices.Sort(scopes)
	add("scope", strings.Join(slices.Compact(scopes), " "))
	add("requested_token_type", r.RequestedTokenType)
	add("actor_token", r.ActorToken)
	add("actor_token_type", r.ActorTokenType)
	return f, nil
}

// TokenExchangeResponse is an RFC 8693 token exchange response.
type TokenExchangeResponse struct {
	// AccessToken is the issued token. Required.
	AccessToken string `json:"access_token"`
	// IssuedTokenType is the token type URN of AccessToken. Required.
	IssuedTokenType string `json:"issued_token_type"`
	// TokenType is the token usage type, for example "Bearer". Required.
	TokenType string `json:"token_type"`
	// ExpiresIn is the optional lifetime in seconds.
	ExpiresIn *int64 `json:"expires_in,omitempty"`
	// Scope is the optional space-delimited granted scope.
	Scope string `json:"scope,omitempty"`
	// RefreshToken is an optional refresh token.
	RefreshToken string `json:"refresh_token,omitempty"`
}

// ValidateTokenExchangeResponse returns [ErrInvalidTokenExchange] unless
// access_token, issued_token_type, and token_type are non-empty and
// expires_in, when present, is non-negative.
func ValidateTokenExchangeResponse(r TokenExchangeResponse) error {
	if r.AccessToken == "" || r.IssuedTokenType == "" || r.TokenType == "" || r.ExpiresIn != nil && *r.ExpiresIn < 0 {
		return ErrInvalidTokenExchange
	}
	return nil
}

// ParseTokenExchangeResponse decodes and validates a JSON token response,
// returning [ErrInvalidTokenExchange] on failure (including a non-integer
// expires_in).
func ParseTokenExchangeResponse(data []byte) (TokenExchangeResponse, error) {
	var r TokenExchangeResponse
	if _, err := rawObject(data); err != nil || json.Unmarshal(data, &r) != nil {
		return TokenExchangeResponse{}, ErrInvalidTokenExchange
	}
	if err := ValidateTokenExchangeResponse(r); err != nil {
		return TokenExchangeResponse{}, err
	}
	return r, nil
}

// TokenExchanger performs the RFC 8693 HTTP exchange with the host's
// authorization server, typically by posting [TokenExchangeForm].
type TokenExchanger interface {
	// Exchange performs the token exchange.
	Exchange(ctx context.Context, req TokenExchangeRequest) (TokenExchangeResponse, error)
}

// TokenExchangerFunc adapts a function to [TokenExchanger].
type TokenExchangerFunc func(ctx context.Context, req TokenExchangeRequest) (TokenExchangeResponse, error)

// Exchange calls f(ctx, req).
func (f TokenExchangerFunc) Exchange(ctx context.Context, req TokenExchangeRequest) (TokenExchangeResponse, error) {
	return f(ctx, req)
}

// ExchangeToken validates req, calls exchanger, and validates the response.
// Exchanger errors are returned unchanged; invalid requests and responses
// yield [ErrInvalidTokenExchange].
func ExchangeToken(ctx context.Context, exchanger TokenExchanger, req TokenExchangeRequest) (TokenExchangeResponse, error) {
	if exchanger == nil {
		return TokenExchangeResponse{}, ErrInvalidTokenExchange
	}
	if err := req.Validate(); err != nil {
		return TokenExchangeResponse{}, err
	}
	resp, err := exchanger.Exchange(ctx, req)
	if err != nil {
		return TokenExchangeResponse{}, err
	}
	if err := ValidateTokenExchangeResponse(resp); err != nil {
		return TokenExchangeResponse{}, err
	}
	return resp, nil
}

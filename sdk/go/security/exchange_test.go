package security_test

import (
	"context"
	"errors"
	"reflect"
	"testing"

	"github.com/dravengarden/blitz-mcp/sdk/go/security"
)

func TestTokenExchangeForm(t *testing.T) {
	req := security.TokenExchangeRequest{
		SubjectToken:       testToken,
		SubjectTokenType:   security.AccessTokenType,
		Resource:           "https://api.example.test/notes",
		Audience:           "notes-api",
		Scopes:             []string{"notes:write", "notes:read", "notes:write"},
		RequestedTokenType: security.JWTTokenType,
		ActorToken:         "actor-" + "synthetic",
		ActorTokenType:     security.IDTokenType,
	}
	form, err := security.TokenExchangeForm(req)
	if err != nil {
		t.Fatal(err)
	}
	want := security.Form{
		{Name: "grant_type", Value: security.TokenExchangeGrantType},
		{Name: "subject_token", Value: testToken},
		{Name: "subject_token_type", Value: security.AccessTokenType},
		{Name: "resource", Value: "https://api.example.test/notes"},
		{Name: "audience", Value: "notes-api"},
		{Name: "scope", Value: "notes:read notes:write"},
		{Name: "requested_token_type", Value: security.JWTTokenType},
		{Name: "actor_token", Value: "actor-synthetic"},
		{Name: "actor_token_type", Value: security.IDTokenType},
	}
	if !reflect.DeepEqual(form, want) {
		t.Fatalf("got %v", form)
	}
	minimal, err := security.TokenExchangeForm(security.TokenExchangeRequest{SubjectToken: "s", SubjectTokenType: security.RefreshTokenType})
	if err != nil || len(minimal) != 3 {
		t.Fatalf("minimal form: %v %v", minimal, err)
	}
	if got := minimal.Encode(); got != "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange&subject_token=s&subject_token_type=urn%3Aietf%3Aparams%3Aoauth%3Atoken-type%3Arefresh_token" {
		t.Fatalf("encode: %s", got)
	}
	bad := []security.TokenExchangeRequest{
		{SubjectTokenType: security.AccessTokenType},
		{SubjectToken: "s"},
		{SubjectToken: "s", SubjectTokenType: "access_token"},
		{SubjectToken: "s", SubjectTokenType: security.AccessTokenType, Resource: "http://api.example.test"},
		{SubjectToken: "s", SubjectTokenType: security.AccessTokenType, Resource: "https://api.example.test/#f"},
		{SubjectToken: "s", SubjectTokenType: security.AccessTokenType, ActorToken: "a"},
		{SubjectToken: "s", SubjectTokenType: security.AccessTokenType, ActorTokenType: security.AccessTokenType},
		{SubjectToken: "s", SubjectTokenType: security.AccessTokenType, ActorToken: "a", ActorTokenType: "jwt"},
		{SubjectToken: "s", SubjectTokenType: security.AccessTokenType, RequestedTokenType: "jwt"},
		{SubjectToken: "s", SubjectTokenType: security.AccessTokenType, Scopes: []string{"a b"}},
	}
	for i, r := range bad {
		if _, err := security.TokenExchangeForm(r); !errors.Is(err, security.ErrInvalidTokenExchange) {
			t.Errorf("case %d: got %v", i, err)
		}
	}
}

func TestTokenExchangeResponse(t *testing.T) {
	r, err := security.ParseTokenExchangeResponse([]byte(`{"access_token":"x","issued_token_type":"urn:ietf:params:oauth:token-type:access_token","token_type":"Bearer","expires_in":60}`))
	if err != nil || r.ExpiresIn == nil || *r.ExpiresIn != 60 {
		t.Fatalf("got %+v %v", r, err)
	}
	for _, raw := range []string{
		`{"issued_token_type":"t","token_type":"Bearer"}`,
		`{"access_token":"x","token_type":"Bearer"}`,
		`{"access_token":"x","issued_token_type":"t"}`,
		`{"access_token":"x","issued_token_type":"t","token_type":"Bearer","expires_in":-1}`,
		`{"access_token":"x","issued_token_type":"t","token_type":"Bearer","expires_in":1.5}`,
		`[]`,
	} {
		if _, err := security.ParseTokenExchangeResponse([]byte(raw)); !errors.Is(err, security.ErrInvalidTokenExchange) {
			t.Errorf("%s: got %v", raw, err)
		}
	}
}

func TestExchangeToken(t *testing.T) {
	req := security.TokenExchangeRequest{SubjectToken: "s", SubjectTokenType: security.AccessTokenType}
	calls := 0
	ex := security.TokenExchangerFunc(func(ctx context.Context, r security.TokenExchangeRequest) (security.TokenExchangeResponse, error) {
		calls++
		if ctx == nil || r.SubjectToken != "s" {
			return security.TokenExchangeResponse{}, errors.New("unexpected")
		}
		return security.TokenExchangeResponse{AccessToken: "x", IssuedTokenType: security.AccessTokenType, TokenType: "N_A"}, nil
	})
	if _, err := security.ExchangeToken(context.Background(), ex, req); err != nil || calls != 1 {
		t.Fatalf("exchange: %v (%d calls)", err, calls)
	}
	if _, err := security.ExchangeToken(context.Background(), ex, security.TokenExchangeRequest{}); !errors.Is(err, security.ErrInvalidTokenExchange) || calls != 1 {
		t.Fatal("invalid requests must not reach the exchanger")
	}
	empty := security.TokenExchangerFunc(func(context.Context, security.TokenExchangeRequest) (security.TokenExchangeResponse, error) {
		return security.TokenExchangeResponse{}, nil
	})
	if _, err := security.ExchangeToken(context.Background(), empty, req); !errors.Is(err, security.ErrInvalidTokenExchange) {
		t.Fatalf("invalid response accepted: %v", err)
	}
	if _, err := security.ExchangeToken(context.Background(), nil, req); !errors.Is(err, security.ErrInvalidTokenExchange) {
		t.Fatalf("nil exchanger: %v", err)
	}
}

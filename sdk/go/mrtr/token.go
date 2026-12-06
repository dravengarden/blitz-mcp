// Package mrtr provides stateless continuation integrity.
package mrtr

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"
)

type Claims struct {
	Principal   string `json:"principal"`
	Method      string `json:"method"`
	Name        string `json:"name"`
	IssuedAtMs  int64  `json:"issuedAtMs"`
	ExpiresAtMs int64  `json:"expiresAtMs"`
}
type Codec struct{ key []byte }

func NewCodec(key []byte) (*Codec, error) {
	if len(key) < 32 {
		return nil, errors.New("key must be at least 32 bytes")
	}
	return &Codec{key: append([]byte(nil), key...)}, nil
}
func (c *Codec) sign(b string) []byte {
	h := hmac.New(sha256.New, c.key)
	_, _ = h.Write([]byte(b))
	return h.Sum(nil)
}
func (c *Codec) Encode(claims Claims) (string, error) {
	if claims.Principal == "" || claims.Method == "" || claims.Name == "" || claims.ExpiresAtMs <= claims.IssuedAtMs {
		return "", fmt.Errorf("invalid continuation claims")
	}
	b, err := json.Marshal(claims)
	if err != nil {
		return "", err
	}
	body := base64.RawURLEncoding.EncodeToString(b)
	return body + "." + base64.RawURLEncoding.EncodeToString(c.sign(body)), nil
}
func (c *Codec) Decode(token, principal, method, name string, now time.Time) (Claims, error) {
	var a Claims
	if len(token) > 16384 {
		return a, fmt.Errorf("continuation too large")
	}
	body, sig, ok := strings.Cut(token, ".")
	mac, err := base64.RawURLEncoding.DecodeString(sig)
	if !ok || err != nil || !hmac.Equal(mac, c.sign(body)) {
		return a, errors.New("invalid continuation")
	}
	b, err := base64.RawURLEncoding.DecodeString(body)
	if err != nil {
		return a, err
	}
	if err = json.Unmarshal(b, &a); err != nil {
		return a, err
	}
	if err := CheckClaims(a, principal, method, name, now); err != nil {
		return Claims{}, err
	}
	return a, nil
}

func CheckClaims(a Claims, principal, method, name string, now time.Time) error {
	if now.UnixMilli() < a.IssuedAtMs || now.UnixMilli() >= a.ExpiresAtMs {
		return fmt.Errorf("expired_or_not_yet_valid")
	}
	if a.Principal == "" || a.Method == "" || a.Name == "" || a.Principal != principal || a.Method != method || a.Name != name {
		return fmt.Errorf("binding_mismatch")
	}
	return nil
}

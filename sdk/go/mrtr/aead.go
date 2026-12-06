package mrtr

import (
	"crypto/aes"
	"crypto/cipher"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"time"
)

// AEADCodec provides encrypted and authenticated continuation claims.
type AEADCodec struct{ aead cipher.AEAD }

func NewAEADCodec(key []byte) (*AEADCodec, error) {
	if len(key) != 32 {
		return nil, fmt.Errorf("AES-256 key required")
	}
	block, err := aes.NewCipher(key)
	if err != nil {
		return nil, err
	}
	aead, err := cipher.NewGCM(block)
	if err != nil {
		return nil, err
	}
	return &AEADCodec{aead}, nil
}
func (c *AEADCodec) Encode(claims Claims) (string, error) {
	if claims.Principal == "" || claims.Method == "" || claims.Name == "" || claims.ExpiresAtMs <= claims.IssuedAtMs {
		return "", fmt.Errorf("invalid continuation claims")
	}
	b, err := json.Marshal(claims)
	if err != nil {
		return "", err
	}
	nonce := make([]byte, c.aead.NonceSize())
	if _, err = rand.Read(nonce); err != nil {
		return "", err
	}
	token := c.aead.Seal(nonce, nonce, b, []byte("blitz-mcp/mrtr/v1"))
	return base64.RawURLEncoding.EncodeToString(token), nil
}
func (c *AEADCodec) Decode(token, principal, method, name string, now time.Time) (Claims, error) {
	var claims Claims
	if len(token) > 16384 {
		return claims, fmt.Errorf("continuation too large")
	}
	data, err := base64.RawURLEncoding.DecodeString(token)
	if err != nil || len(data) < c.aead.NonceSize() {
		return claims, fmt.Errorf("invalid continuation")
	}
	n := c.aead.NonceSize()
	b, err := c.aead.Open(nil, data[:n], data[n:], []byte("blitz-mcp/mrtr/v1"))
	if err != nil {
		return claims, fmt.Errorf("invalid continuation")
	}
	if err = json.Unmarshal(b, &claims); err != nil {
		return Claims{}, err
	}
	if err = CheckClaims(claims, principal, method, name, now); err != nil {
		return Claims{}, err
	}
	return claims, nil
}

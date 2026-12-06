package discovery

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
)

type Request struct {
	Method string         `json:"method"`
	Params map[string]any `json:"params"`
}

func Headers(r Request) map[string]string {
	h := map[string]string{"Mcp-Method": r.Method}
	if meta, ok := r.Params["_meta"].(map[string]any); ok {
		if v, ok := meta["io.modelcontextprotocol/protocolVersion"].(string); ok {
			h["Mcp-Protocol-Version"] = v
		}
	}
	field := map[string]string{"tools/call": "name", "prompts/get": "name", "resources/read": "uri", "skills/get": "uri", "resources/directory/read": "uri", "tasks/get": "taskId", "tasks/update": "taskId", "tasks/cancel": "taskId"}[r.Method]
	if v, ok := r.Params[field].(string); ok && field != "" {
		h["Mcp-Name"] = v
	}
	return h
}
func CheckHeaders(expected map[string]string, received http.Header) error {
	for k, v := range expected {
		if received.Get(k) != v {
			return fmt.Errorf("header_mismatch")
		}
	}
	if expected["Mcp-Name"] == "" && received.Get("Mcp-Name") != "" {
		return fmt.Errorf("header_mismatch")
	}
	return nil
}
func Routing(next http.Handler, maxBytes int64) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost {
			next.ServeHTTP(w, r)
			return
		}
		b, err := io.ReadAll(http.MaxBytesReader(w, r.Body, maxBytes))
		if err != nil {
			http.Error(w, "invalid body", 400)
			return
		}
		_ = r.Body.Close()
		var req Request
		if json.Unmarshal(b, &req) != nil || CheckHeaders(Headers(req), r.Header) != nil {
			http.Error(w, "routing mismatch", 400)
			return
		}
		r.Body = io.NopCloser(bytes.NewReader(b))
		next.ServeHTTP(w, r)
	})
}

// MirrorTransport adds the routing mirrors for extension methods that the
// upstream SDK does not yet know. Core SDK headers are left untouched.
type MirrorTransport struct {
	Base     http.RoundTripper
	MaxBytes int64
}

func (t MirrorTransport) RoundTrip(r *http.Request) (*http.Response, error) {
	base := t.Base
	if base == nil {
		base = http.DefaultTransport
	}
	if r.Method != http.MethodPost || r.GetBody == nil {
		return base.RoundTrip(r)
	}
	copyBody, err := r.GetBody()
	if err != nil {
		return nil, err
	}
	defer func() { _ = copyBody.Close() }()
	limit := t.MaxBytes
	if limit <= 0 {
		limit = 16 << 20
	}
	b, err := io.ReadAll(io.LimitReader(copyBody, limit+1))
	if err != nil {
		return nil, err
	}
	if int64(len(b)) > limit {
		return nil, fmt.Errorf("request too large")
	}
	var req Request
	if err = json.Unmarshal(b, &req); err != nil {
		return nil, err
	}
	out := r.Clone(r.Context())
	for k, v := range Headers(req) {
		if out.Header.Get(k) == "" {
			out.Header.Set(k, v)
		}
	}
	return base.RoundTrip(out)
}

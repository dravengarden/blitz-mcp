// Package protocol provides shared stateless MCP primitives.
package protocol

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"strings"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

const Version = "2026-07-28"

type ToolHandler[In, Out any] func(context.Context, *mcp.CallToolRequest, In) (*mcp.CallToolResult, Out, error)

func AddTool[In, Out any](s *mcp.Server, t *mcp.Tool, h ToolHandler[In, Out]) {
	mcp.AddTool(s, t, mcp.ToolHandlerFor[In, Out](h))
}

func Digest(b []byte) string { return fmt.Sprintf("sha256:%x", sha256.Sum256(b)) }

// CanonicalJSON encodes the restricted conformance JSON subset.
func CanonicalJSON(v any) ([]byte, error) {
	b, err := json.Marshal(v)
	if err != nil {
		return nil, err
	}
	d := json.NewDecoder(bytes.NewReader(b))
	d.UseNumber()
	var x any
	if err = d.Decode(&x); err != nil {
		return nil, err
	}
	var out bytes.Buffer
	enc := json.NewEncoder(&out)
	enc.SetEscapeHTML(false)
	if err = enc.Encode(x); err != nil {
		return nil, err
	}
	return []byte(strings.TrimSuffix(out.String(), "\n")), nil
}

func NewServer(name, version string, caps *mcp.ServerCapabilities) *mcp.Server {
	if caps == nil {
		caps = &mcp.ServerCapabilities{}
	}
	s := mcp.NewServer(&mcp.Implementation{Name: name, Version: version}, &mcp.ServerOptions{Capabilities: caps, SupportedProtocolVersions: []string{Version}})
	s.AddReceivingMiddleware(func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, req mcp.Request) (mcp.Result, error) {
			if method == "initialize" || method == "notifications/initialized" {
				return nil, fmt.Errorf("legacy protocol disabled")
			}
			return next(ctx, method, req)
		}
	})
	return s
}

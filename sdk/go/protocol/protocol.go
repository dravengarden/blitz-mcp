// Package protocol provides shared stateless MCP primitives.
package protocol

import (
	"context"
	"crypto/sha256"
	"fmt"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

const Version = "2026-07-28"

type ToolHandler[In, Out any] func(context.Context, *mcp.CallToolRequest, In) (*mcp.CallToolResult, Out, error)

func AddTool[In, Out any](s *mcp.Server, t *mcp.Tool, h ToolHandler[In, Out]) {
	mcp.AddTool(s, t, mcp.ToolHandlerFor[In, Out](h))
}

func Digest(b []byte) string { return fmt.Sprintf("sha256:%x", sha256.Sum256(b)) }

func NewServer(name, version string, caps *mcp.ServerCapabilities) *mcp.Server {
	return NewServerWithOptions(name, version, mcp.ServerOptions{Capabilities: caps})
}
func NewServerWithOptions(name, version string, opts mcp.ServerOptions) *mcp.Server {
	if opts.Capabilities == nil {
		opts.Capabilities = &mcp.ServerCapabilities{}
	}
	opts.SupportedProtocolVersions = []string{Version}
	s := mcp.NewServer(&mcp.Implementation{Name: name, Version: version}, &opts)
	s.AddReceivingMiddleware(func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, req mcp.Request) (mcp.Result, error) {
			if method == "initialize" || method == "notifications/initialized" {
				return nil, fmt.Errorf("legacy protocol disabled")
			}
			return next(ctx, method, req)
		}
	})
	s.AddReceivingMiddleware(RequireExtensions(map[string]string{"skills/list": "io.modelcontextprotocol/skills", "skills/get": "io.modelcontextprotocol/skills", "resources/directory/read": "io.modelcontextprotocol/skills", "tasks/get": "io.modelcontextprotocol/tasks", "tasks/update": "io.modelcontextprotocol/tasks", "tasks/cancel": "io.modelcontextprotocol/tasks"}))
	return s
}

// Package ui builds separate app resources and compact model summaries.
package ui

import (
	"context"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/dravengarden/blitz-mcp/sdk/go/resources"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

const MIME = "text/html;profile=mcp-app"

func Register(s *mcp.Server, uri, html string, csp map[string]any) error {
	if err := resources.Guard(uri, "ui"); err != nil {
		return err
	}
	s.AddResource(&mcp.Resource{URI: uri, Name: uri, MIMEType: MIME}, func(_ context.Context, _ *mcp.ReadResourceRequest) (*mcp.ReadResourceResult, error) {
		return &mcp.ReadResourceResult{Contents: []*mcp.ResourceContents{{URI: uri, MIMEType: MIME, Text: html, Meta: mcp.Meta{"ui": map[string]any{"csp": csp}}}}}, nil
	})
	return nil
}
func Summary(v any, budget int) (*mcp.CallToolResult, error) {
	b, err := protocol.CanonicalJSON(v)
	if err != nil {
		return nil, err
	}
	if len(b) > budget {
		return nil, fmt.Errorf("summary exceeds budget")
	}
	return &mcp.CallToolResult{StructuredContent: v}, nil
}

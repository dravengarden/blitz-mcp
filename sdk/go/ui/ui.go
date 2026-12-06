// Package ui builds separate app resources and compact model summaries.
package ui

import (
	"context"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/dravengarden/blitz-mcp/sdk/go/resources"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"net/url"
	"strings"
)

const MIME = "text/html;profile=mcp-app"

func Register(s *mcp.Server, uri, html string, csp map[string]any) error {
	if err := resources.Guard(uri, "ui"); err != nil {
		return err
	}
	if err := validateCSP(csp); err != nil {
		return err
	}
	s.AddResource(&mcp.Resource{URI: uri, Name: uri, MIMEType: MIME}, func(_ context.Context, _ *mcp.ReadResourceRequest) (*mcp.ReadResourceResult, error) {
		return &mcp.ReadResourceResult{Contents: []*mcp.ResourceContents{{URI: uri, MIMEType: MIME, Text: html, Meta: mcp.Meta{"ui": map[string]any{"csp": csp}}}}}, nil
	})
	return nil
}
func Summary(v any, budget int) (*mcp.CallToolResult, error) {
	b, err := protocol.CompactJSON(v)
	if err != nil {
		return nil, err
	}
	if len(b) > budget {
		return nil, fmt.Errorf("summary exceeds budget")
	}
	return &mcp.CallToolResult{StructuredContent: v}, nil
}

// Bind marks a tool as having a separate app resource.
func Bind(t *mcp.Tool, uri string) error {
	if err := resources.Guard(uri, "ui"); err != nil {
		return err
	}
	if t.Meta == nil {
		t.Meta = mcp.Meta{}
	}
	t.Meta["ui"] = map[string]any{"resourceUri": uri, "visibility": []string{"model", "app"}}
	return nil
}

func validateCSP(csp map[string]any) error {
	for key, value := range csp {
		switch key {
		case "connectDomains", "resourceDomains", "frameDomains", "baseUriDomains":
		default:
			return fmt.Errorf("unknown CSP directive")
		}
		var items []string
		switch x := value.(type) {
		case []string:
			items = x
		case []any:
			for _, v := range x {
				s, ok := v.(string)
				if !ok {
					return fmt.Errorf("invalid CSP value")
				}
				items = append(items, s)
			}
		default:
			return fmt.Errorf("invalid CSP value")
		}
		for _, item := range items {
			u, err := url.Parse(item)
			if err != nil || u.Scheme != "https" || u.Host == "" || u.User != nil || u.Path != "" || u.RawQuery != "" || u.Fragment != "" || strings.Contains(u.Host, "*") {
				return fmt.Errorf("invalid CSP origin")
			}
		}
	}
	return nil
}

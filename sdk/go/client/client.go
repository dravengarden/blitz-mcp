// Package client configures the official MCP client with stable extensions.
package client

import (
	"context"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/observability"
	"github.com/dravengarden/blitz-mcp/sdk/go/skills"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

func New(name, version string, enableSkills bool) (*mcp.Client, error) {
	c := mcp.NewClient(&mcp.Implementation{Name: name, Version: version}, &mcp.ClientOptions{})
	c.AddSendingMiddleware(func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, r mcp.Request) (mcp.Result, error) {
			if method == "initialize" || method == "notifications/initialized" {
				return nil, fmt.Errorf("legacy protocol disabled")
			}
			if mcp.HasParams(r) {
				meta := r.GetParams().GetMeta()
				if meta == nil {
					meta = map[string]any{}
				}
				observability.Inject(ctx, meta)
				r.GetParams().SetMeta(meta)
			}
			return next(ctx, method, r)
		}
	})
	if enableSkills {
		if err := mcp.AddSendingCustomMethod[*skills.Params, *skills.ListResult](c, "skills/list"); err != nil {
			return nil, err
		}
		if err := mcp.AddSendingCustomMethod[*skills.Params, *skills.GetResult](c, "skills/get"); err != nil {
			return nil, err
		}
	}
	return c, nil
}
func GetSkill(ctx context.Context, s *mcp.ClientSession, uri string) (skills.Skill, error) {
	r, err := mcp.CallCustomMethod[*skills.Params, *skills.GetResult](ctx, s, "skills/get", &skills.Params{URI: uri})
	if err != nil {
		return skills.Skill{}, err
	}
	return r.Skill, nil
}
func ReadVerified(ctx context.Context, s *mcp.ClientSession, entry skills.Skill, uri string) ([]byte, error) {
	r, err := s.ReadResource(ctx, &mcp.ReadResourceParams{URI: uri})
	if err != nil {
		return nil, err
	}
	if len(r.Contents) != 1 || r.Contents[0].URI != uri {
		return nil, fmt.Errorf("unexpected resource")
	}
	b := r.Contents[0].Blob
	if b == nil {
		b = []byte(r.Contents[0].Text)
	}
	if err = skills.Verify(entry, uri, b); err != nil {
		return nil, err
	}
	return b, nil
}

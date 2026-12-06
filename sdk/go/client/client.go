// Package client configures the official MCP client with stable extensions.
package client

import (
	"context"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/observability"
	"github.com/dravengarden/blitz-mcp/sdk/go/skills"
	"github.com/dravengarden/blitz-mcp/sdk/go/tasks"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

func New(name, version string, enableSkills bool) (*mcp.Client, error) {
	return NewWithOptions(name, version, Options{Skills: enableSkills})
}

type Options struct {
	Skills, Directory, Tasks bool
	MCP                      mcp.ClientOptions
}

func NewWithOptions(name, version string, o Options) (*mcp.Client, error) {
	if o.MCP.Capabilities == nil {
		o.MCP.Capabilities = &mcp.ClientCapabilities{}
	}
	if o.Skills {
		o.MCP.Capabilities.AddExtension(skills.Extension, map[string]any{"directoryRead": o.Directory})
	}
	if o.Tasks {
		o.MCP.Capabilities.AddExtension(tasks.Extension, nil)
	}
	c := mcp.NewClient(&mcp.Implementation{Name: name, Version: version}, &o.MCP)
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
	if o.Skills {
		if err := mcp.AddSendingCustomMethod[*skills.Params, *skills.ListResult](c, "skills/list"); err != nil {
			return nil, err
		}
		if err := mcp.AddSendingCustomMethod[*skills.Params, *skills.GetResult](c, "skills/get"); err != nil {
			return nil, err
		}
	}
	if o.Directory {
		if err := mcp.AddSendingCustomMethod[*skills.Params, *skills.DirectoryResult](c, "resources/directory/read"); err != nil {
			return nil, err
		}
	}
	if o.Tasks {
		if err := mcp.AddSendingCustomMethod[*tasks.Params, *tasks.GetResult[any]](c, "tasks/get"); err != nil {
			return nil, err
		}
		for _, m := range []string{"tasks/update", "tasks/cancel"} {
			if err := mcp.AddSendingCustomMethod[*tasks.Params, *tasks.Ack](c, m); err != nil {
				return nil, err
			}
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

// Connect opens a stateless SDK connection. Its cache belongs to the caller's
// entire authorization context; reconnect whenever that context changes.
func Connect(ctx context.Context, c *mcp.Client, t mcp.Transport) (*mcp.ClientSession, error) {
	s, err := c.Connect(ctx, t, &mcp.ClientSessionOptions{ProtocolVersion: "2026-07-28"})
	if err != nil {
		return nil, err
	}
	if s.InitializeResult().ProtocolVersion != "2026-07-28" {
		_ = s.Close()
		return nil, fmt.Errorf("unsupported protocol version")
	}
	return s, nil
}

package skills

import (
	"context"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"sort"
	"strings"
)

type DirectoryResult struct {
	mcp.ResultBase
	ResultType string `json:"resultType"`
	mcp.Cacheable
	Resources []*mcp.Resource `json:"resources"`
}

func Directory(ctx context.Context, p Provider, uri string) ([]*mcp.Resource, error) {
	entries, err := p.List(ctx)
	if err != nil {
		return nil, err
	}
	root := strings.TrimSuffix(uri, "/") + "/"
	children := map[string]*mcp.Resource{}
	for _, e := range entries {
		for _, f := range e.Resources {
			rest, ok := strings.CutPrefix(f.URI, root)
			if !ok || rest == "" {
				continue
			}
			name, _, dir := strings.Cut(rest, "/")
			child := root + name
			mime := ""
			if dir {
				mime = "inode/directory"
			} else if strings.HasSuffix(name, ".md") {
				mime = "text/markdown"
			}
			children[child] = &mcp.Resource{URI: child, Name: name, MIMEType: mime}
		}
	}
	if len(children) == 0 {
		return nil, fmt.Errorf("directory not found")
	}
	out := make([]*mcp.Resource, 0, len(children))
	for _, r := range children {
		out = append(out, r)
	}
	return DirectoryChildren(uri, out), nil
}
func RegisterDirectory(s *mcp.Server, p Provider, ttl int) error {
	return mcp.AddReceivingCustomMethod(s, "resources/directory/read", func(ctx context.Context, _ *mcp.ServerSession, pms *Params) (*DirectoryResult, error) {
		children, err := Directory(ctx, p, pms.URI)
		if err != nil {
			return nil, err
		}
		return &DirectoryResult{ResultType: "complete", Cacheable: mcp.Cacheable{TTLMs: ttl, CacheScope: "private"}, Resources: children}, nil
	})
}

// DirectoryChildren selects and orders only the immediately contained entries.
func DirectoryChildren(uri string, entries []*mcp.Resource) []*mcp.Resource {
	root := strings.TrimSuffix(uri, "/") + "/"
	children := []*mcp.Resource{}
	for _, r := range entries {
		if suffix, ok := strings.CutPrefix(r.URI, root); ok && suffix != "" && !strings.Contains(suffix, "/") {
			children = append(children, r)
		}
	}
	sort.Slice(children, func(i, j int) bool { return children[i].URI < children[j].URI })
	return children
}

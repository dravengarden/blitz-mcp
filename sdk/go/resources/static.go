package resources

import (
	"context"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/yosida95/uritemplate/v3"
	"io/fs"
)

func RegisterFS(s *mcp.Server, resource *mcp.Resource, source fs.FS, path string, maxBytes int64, cache mcp.Cacheable) {
	s.AddResource(resource, func(ctx context.Context, _ *mcp.ReadResourceRequest) (*mcp.ReadResourceResult, error) {
		b, err := ReadFS(ctx, source, path, maxBytes)
		if err != nil {
			return nil, err
		}
		return &mcp.ReadResourceResult{Cacheable: cache, Contents: []*mcp.ResourceContents{{URI: resource.URI, MIMEType: resource.MIMEType, Blob: b}}}, nil
	})
}
func Match(template, uri string) (uritemplate.Values, error) {
	t, err := uritemplate.New(template)
	if err != nil {
		return nil, err
	}
	v := t.Match(uri)
	if v == nil {
		return nil, fmt.Errorf("template does not match")
	}
	return v, nil
}

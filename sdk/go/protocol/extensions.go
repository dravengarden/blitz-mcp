package protocol

import (
	"context"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// RequireExtensions rejects extension RPCs when the caller has not advertised
// the corresponding capability in its stateless request metadata.
func RequireExtensions(methods map[string]string) mcp.Middleware {
	return func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, r mcp.Request) (mcp.Result, error) {
			if extension, ok := methods[method]; ok {
				if !mcp.HasParams(r) {
					return nil, fmt.Errorf("missing extension capability")
				}
				meta := r.GetParams().GetMeta()
				caps, ok := meta["io.modelcontextprotocol/clientCapabilities"].(map[string]any)
				if !ok {
					return nil, fmt.Errorf("missing extension capability")
				}
				extensions, ok := caps["extensions"].(map[string]any)
				if !ok {
					return nil, fmt.Errorf("missing extension capability")
				}
				if _, ok := extensions[extension]; !ok {
					return nil, fmt.Errorf("missing extension capability")
				}
			}
			return next(ctx, method, r)
		}
	}
}

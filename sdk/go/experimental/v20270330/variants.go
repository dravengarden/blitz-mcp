package v20270330

import (
	"context"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/discovery"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

const VariantMeta = "io.modelcontextprotocol/server-variant"

type Variant struct {
	Name  string
	Tools []*mcp.Tool
}

// VariantCatalog selects a tool catalog for an explicitly negotiated variant.
func VariantCatalog(enabled bool, variants []Variant, budget int) mcp.Middleware {
	return func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, r mcp.Request) (mcp.Result, error) {
			if !enabled || method != "tools/list" {
				return next(ctx, method, r)
			}
			if !mcp.HasParams(r) {
				return nil, fmt.Errorf("missing parameters")
			}
			selected, _ := r.GetParams().GetMeta()[VariantMeta].(string)
			names := make([]string, 0, len(variants))
			for _, v := range variants {
				names = append(names, v.Name)
			}
			name, err := SelectVariant(names, selected)
			if err != nil {
				return nil, err
			}
			for _, v := range variants {
				if v.Name == name {
					tools, err := discovery.Tools(v.Tools, budget)
					if err != nil {
						return nil, err
					}
					return &mcp.ListToolsResult{Tools: tools}, nil
				}
			}
			return nil, fmt.Errorf("unknown variant")
		}
	}
}

// Package discovery provides deterministic catalog helpers.
package discovery

import (
	"context"
	"encoding/json"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/santhosh-tekuri/jsonschema/v6"
	"sort"
)

func Tools(tools []*mcp.Tool, budget int) ([]*mcp.Tool, error) {
	out := append([]*mcp.Tool(nil), tools...)
	sort.Slice(out, func(i, j int) bool { return out[i].Name < out[j].Name })
	for i, t := range out {
		if i > 0 && out[i-1].Name == t.Name {
			return nil, fmt.Errorf("duplicate tool")
		}
		for _, schema := range []any{t.InputSchema, t.OutputSchema} {
			if schema != nil {
				b, e := protocol.CompactJSON(schema)
				if e != nil {
					return nil, e
				}
				var doc any
				if err := json.Unmarshal(b, &doc); err != nil {
					return nil, err
				}
				compiler := jsonschema.NewCompiler()
				compiler.UseLoader(protocol.OfflineLoader{})
				if err := compiler.AddResource("https://example.test/tool", doc); err != nil {
					return nil, fmt.Errorf("invalid_schema: %w", err)
				}
				if _, err := compiler.Compile("https://example.test/tool"); err != nil {
					return nil, fmt.Errorf("invalid_schema: %w", err)
				}
				budget -= len(b)
			}
		}
	}
	if budget < 0 {
		return nil, fmt.Errorf("schema budget exceeded")
	}
	return out, nil
}

func BudgetMiddleware(budget int) mcp.Middleware {
	return func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, req mcp.Request) (mcp.Result, error) {
			result, err := next(ctx, method, req)
			if err != nil || method != "tools/list" {
				return result, err
			}
			if list, ok := result.(*mcp.ListToolsResult); ok {
				tools, err := Tools(list.Tools, budget)
				if err != nil {
					return nil, err
				}
				list.Tools = tools
			}
			return result, nil
		}
	}
}

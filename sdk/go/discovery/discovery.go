// Package discovery provides deterministic catalog helpers.
package discovery

import (
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/modelcontextprotocol/go-sdk/mcp"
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
				b, e := protocol.CanonicalJSON(schema)
				if e != nil {
					return nil, e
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

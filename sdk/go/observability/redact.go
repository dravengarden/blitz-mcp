package observability

import (
	"context"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"slices"
)

var allowed = map[string][]string{
	"mcp.method.name":       {"tools/call", "tools/list", "resources/read", "resources/list", "server/discover", "skills/list", "skills/get", "tasks/get", "tasks/update", "tasks/cancel", "subscriptions/listen", "other"},
	"gen_ai.operation.name": {"execute_tool", "other"},
	"gen_ai.tool.name":      {"summarize", "lookup", "other"},
	"error.type":            {"invalid_argument", "permission_denied", "internal", "other"},
	"blitz.outcome":         {"ok", "error", "cancelled"},
}

func Redact(in map[string]any) map[string]any {
	out := map[string]any{}
	for k, values := range allowed {
		if v, ok := in[k]; ok {
			if str, ok := v.(string); ok && slices.Contains(values, str) {
				out[k] = str
			} else if slices.Contains(values, "other") {
				out[k] = "other"
			}
		}
	}
	return out
}

// Sink receives only the fixed telemetry dimensions after redaction.
type Sink interface {
	Record(context.Context, map[string]any)
}

func Middleware(sink Sink) mcp.Middleware {
	return func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, r mcp.Request) (mcp.Result, error) {
			result, err := next(ctx, method, r)
			if sink != nil {
				attributes := map[string]any{"mcp.method.name": method, "blitz.outcome": "ok"}
				if err != nil {
					attributes["blitz.outcome"] = "error"
					attributes["error.type"] = "other"
				}
				if ctx.Err() != nil {
					attributes["blitz.outcome"] = "cancelled"
				}
				if method == "tools/call" {
					attributes["gen_ai.operation.name"] = "execute_tool"
					if r, ok := r.(*mcp.CallToolRequest); ok {
						attributes["gen_ai.tool.name"] = r.Params.Name
					}
				}
				sink.Record(ctx, Redact(attributes))
			}
			return result, err
		}
	}
}

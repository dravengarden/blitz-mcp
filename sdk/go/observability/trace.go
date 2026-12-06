// Package observability propagates trace context without exporting payloads.
package observability

import (
	"context"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"regexp"
	"strings"
)

type traceKey struct{}

var parentPattern = regexp.MustCompile("^[0-9a-f]{2}-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}$")

func Extract(ctx context.Context, meta map[string]any) context.Context {
	p, ok := meta["traceparent"].(string)
	if !ok || !parentPattern.MatchString(p) || strings.HasPrefix(p, "ff-") || p[3:35] == strings.Repeat("0", 32) || p[36:52] == strings.Repeat("0", 16) {
		return ctx
	}
	out := map[string]string{"traceparent": p}
	for _, k := range []string{"tracestate", "baggage"} {
		if v, ok := meta[k].(string); ok {
			out[k] = v
		}
	}
	return context.WithValue(ctx, traceKey{}, out)
}
func Inject(ctx context.Context, meta map[string]any) {
	if trace, ok := ctx.Value(traceKey{}).(map[string]string); ok {
		for k, v := range trace {
			meta[k] = v
		}
	}
}
func Receiving(next mcp.MethodHandler) mcp.MethodHandler {
	return func(ctx context.Context, method string, r mcp.Request) (mcp.Result, error) {
		if mcp.HasParams(r) {
			ctx = Extract(ctx, r.GetParams().GetMeta())
		}
		return next(ctx, method, r)
	}
}

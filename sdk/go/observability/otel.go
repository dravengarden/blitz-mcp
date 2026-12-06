package observability

import (
	"context"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"go.opentelemetry.io/otel/attribute"
	"go.opentelemetry.io/otel/codes"
	"go.opentelemetry.io/otel/metric"
	"go.opentelemetry.io/otel/trace"
	"time"
)

// OTel instruments MCP operations with bounded attributes and no payloads.
// The caller supplies its own tracer and meter; this package creates no exporter.
func OTel(tracer trace.Tracer, meter metric.Meter) (mcp.Middleware, error) {
	if tracer == nil || meter == nil {
		return nil, fmt.Errorf("tracer and meter required")
	}
	duration, err := meter.Float64Histogram("mcp.server.operation.duration", metric.WithUnit("s"))
	if err != nil {
		return nil, err
	}
	count, err := meter.Int64Counter("mcp.server.operation.count")
	if err != nil {
		return nil, err
	}
	return func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, r mcp.Request) (mcp.Result, error) {
			if mcp.HasParams(r) {
				ctx = Extract(ctx, r.GetParams().GetMeta())
			}
			bounded := Redact(map[string]any{"mcp.method.name": method, "blitz.outcome": "ok"})
			spanName := bounded["mcp.method.name"].(string)
			ctx, span := tracer.Start(ctx, spanName, trace.WithSpanKind(trace.SpanKindServer))
			defer span.End()
			started := time.Now()
			result, err := next(ctx, method, r)
			if err != nil {
				bounded["blitz.outcome"] = "error"
				bounded["error.type"] = "other"
				span.SetStatus(codes.Error, "MCP operation failed")
			}
			if ctx.Err() != nil {
				bounded["blitz.outcome"] = "cancelled"
			}
			if method == "tools/call" {
				bounded["gen_ai.operation.name"] = "execute_tool"
				if request, ok := r.(*mcp.CallToolRequest); ok {
					bounded["gen_ai.tool.name"] = request.Params.Name
				}
			}
			attributes := []attribute.KeyValue{}
			for k, v := range Redact(bounded) {
				attributes = append(attributes, attribute.String(k, v.(string)))
			}
			span.SetAttributes(attributes...)
			opts := metric.WithAttributes(attributes...)
			duration.Record(ctx, time.Since(started).Seconds(), opts)
			count.Add(ctx, 1, opts)
			return result, err
		}
	}, nil
}

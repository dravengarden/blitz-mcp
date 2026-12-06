package tasks

import (
	"context"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"time"
)

const TaskIDMeta = "io.modelcontextprotocol/tasks/taskId"

type Created struct {
	mcp.ResultBase
	ResultType    string    `json:"resultType"`
	ID            string    `json:"taskId"`
	Status        string    `json:"status"`
	CreatedAt     time.Time `json:"createdAt"`
	LastUpdatedAt time.Time `json:"lastUpdatedAt"`
	TTL           *int64    `json:"ttlMs"`
	PollInterval  int64     `json:"pollIntervalMs,omitempty"`
}

// Create persists task state before publishing a task result. Only clients
// advertising the extension can receive the alternate result.
func Create[T any](ctx context.Context, store TaskStore[T], caps *mcp.ClientCapabilities, t Task[T]) (*Created, error) {
	if caps == nil {
		return nil, fmt.Errorf("missing_client_capability")
	}
	if _, ok := caps.Extensions[Extension]; !ok {
		return nil, fmt.Errorf("missing_client_capability")
	}
	if t.Status != "working" {
		return nil, fmt.Errorf("invalid initial status")
	}
	now := time.Now().UTC()
	t.CreatedAt = now
	t.LastUpdatedAt = now
	if err := store.Create(ctx, t); err != nil {
		return nil, err
	}
	result, err := CreationResult(t, caps, true)
	if err != nil {
		return nil, err
	}
	result.Meta = mcp.Meta{TaskIDMeta: t.ID}
	return result, nil
}

// CreationMiddleware supplies the extension result for a registered tool.
// Registration of the tool's schema remains the caller's responsibility.
func CreationMiddleware(name string, create func(context.Context, *mcp.CallToolRequest) (*Created, error)) mcp.Middleware {
	return func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, r mcp.Request) (mcp.Result, error) {
			if method == "tools/call" {
				if req, ok := r.(*mcp.CallToolRequest); ok && req.Params.Name == name {
					return create(ctx, req)
				}
			}
			return next(ctx, method, r)
		}
	}
}

// CreationResult constructs the standard flat alternate result after the
// application confirms persistence and capability negotiation.
func CreationResult[T any](t Task[T], caps *mcp.ClientCapabilities, durable bool) (*Created, error) {
	if caps == nil {
		return nil, fmt.Errorf("missing_client_capability")
	}
	if _, ok := caps.Extensions[Extension]; !ok {
		return nil, fmt.Errorf("missing_client_capability")
	}
	if !durable {
		return nil, fmt.Errorf("task_not_durable")
	}
	if t.ID == "" || t.Status != "working" || t.CreatedAt.IsZero() || t.LastUpdatedAt.Before(t.CreatedAt) || t.TTL != nil && *t.TTL < 0 || t.PollInterval < 0 {
		return nil, fmt.Errorf("invalid task")
	}
	return &Created{ResultType: "task", ID: t.ID, Status: t.Status, CreatedAt: t.CreatedAt, LastUpdatedAt: t.LastUpdatedAt, TTL: t.TTL, PollInterval: t.PollInterval}, nil
}

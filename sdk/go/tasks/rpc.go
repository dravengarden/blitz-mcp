package tasks

import (
	"context"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"maps"
)

const Extension = "io.modelcontextprotocol/tasks"

type Params struct {
	mcp.ParamsBase
	ID             string         `json:"taskId"`
	InputResponses map[string]any `json:"inputResponses,omitempty"`
}
type GetResult[T any] struct {
	mcp.ResultBase
	ResultType string `json:"resultType"`
	Task[T]
}
type Ack struct {
	mcp.ResultBase
	ResultType string `json:"resultType"`
}

// Register binds task operations to an application-supplied authorization check.
// The check must resolve a trusted caller identity, not untrusted request metadata.
func Register[T any](s *mcp.Server, store TaskStore[T], authorize func(context.Context, string) bool) error {
	if authorize == nil {
		return fmt.Errorf("task authorization required")
	}
	if err := mcp.AddReceivingCustomMethod(s, "tasks/get", func(ctx context.Context, _ *mcp.ServerSession, p *Params) (*GetResult[T], error) {
		if !authorize(ctx, p.ID) {
			return nil, fmt.Errorf("task not found")
		}
		t, err := store.Get(ctx, p.ID)
		return &GetResult[T]{ResultType: "complete", Task: t}, err
	}); err != nil {
		return err
	}
	for _, method := range []string{"tasks/update", "tasks/cancel"} {
		if err := mcp.AddReceivingCustomMethod(s, method, func(ctx context.Context, _ *mcp.ServerSession, p *Params) (*Ack, error) {
			if !authorize(ctx, p.ID) {
				return nil, fmt.Errorf("task not found")
			}
			_, err := store.Update(ctx, p.ID, func(t Task[T]) (Task[T], error) {
				if method == "tasks/cancel" {
					return Transition(t, method)
				}
				return UpdateInput(t, p.InputResponses)
			})
			return &Ack{ResultType: "complete"}, err
		}); err != nil {
			return err
		}
	}
	return nil
}
func UpdateInput[T any](t Task[T], responses map[string]any) (Task[T], error) {
	if t.Status != "input_required" || t.CancelRequested || !maps.EqualFunc(t.InputRequests, responses, func(_, _ any) bool { return true }) {
		return t, fmt.Errorf("invalid input responses")
	}
	t.Status = "working"
	t.InputRequests = nil
	t.InputResponses = responses
	return t, nil
}

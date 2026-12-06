package v20270330

import (
	"context"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

type EventType struct {
	Name          string   `json:"name"`
	Description   string   `json:"description"`
	Delivery      []string `json:"delivery"`
	InputSchema   any      `json:"inputSchema"`
	PayloadSchema any      `json:"payloadSchema"`
}
type EventParams struct {
	mcp.ParamsBase
	Name      string         `json:"name,omitempty"`
	Arguments map[string]any `json:"arguments,omitempty"`
	Cursor    *string        `json:"cursor,omitempty"`
	MaxAgeMs  *int64         `json:"maxAgeMs,omitempty"`
	MaxEvents int            `json:"maxEvents,omitempty"`
}
type ListEventsResult struct {
	mcp.ResultBase
	ResultType string      `json:"resultType"`
	Events     []EventType `json:"events"`
	NextCursor string      `json:"nextCursor,omitempty"`
}
type PollEventsResult struct {
	mcp.ResultBase
	ResultType string  `json:"resultType"`
	Events     []Event `json:"events"`
	Cursor     *string `json:"cursor"`
	Truncated  bool    `json:"truncated"`
	HasMore    bool    `json:"hasMore"`
	NextPollMs int64   `json:"nextPollMs"`
}
type EventProvider interface {
	List(context.Context, *EventParams) ([]EventType, string, error)
	Poll(context.Context, *EventParams) ([]Event, *string, error)
}

func RegisterEvents(s *mcp.Server, enabled bool, p EventProvider) error {
	if !enabled || p == nil {
		return fmt.Errorf("preview disabled or provider missing")
	}
	if err := mcp.AddReceivingCustomMethod(s, "events/list", func(ctx context.Context, _ *mcp.ServerSession, q *EventParams) (*ListEventsResult, error) {
		items, cursor, err := p.List(ctx, q)
		if items == nil {
			items = []EventType{}
		}
		return &ListEventsResult{ResultType: "complete", Events: items, NextCursor: cursor}, err
	}); err != nil {
		return err
	}
	return mcp.AddReceivingCustomMethod(s, "events/poll", func(ctx context.Context, _ *mcp.ServerSession, q *EventParams) (*PollEventsResult, error) {
		items, cursor, err := p.Poll(ctx, q)
		if items == nil {
			items = []Event{}
		}
		return &PollEventsResult{ResultType: "complete", Events: items, Cursor: cursor}, err
	})
}

type ListInterceptorsResult struct {
	mcp.ResultBase
	ResultType   string        `json:"resultType"`
	Interceptors []Interceptor `json:"interceptors"`
}

func RegisterInterceptors(s *mcp.Server, enabled bool, list func(context.Context) ([]Interceptor, error)) error {
	if !enabled || list == nil {
		return fmt.Errorf("preview disabled or provider missing")
	}
	return mcp.AddReceivingCustomMethod(s, "interceptors/list", func(ctx context.Context, _ *mcp.ServerSession, _ *mcp.ParamsBase) (*ListInterceptorsResult, error) {
		i, e := list(ctx)
		if i == nil {
			i = []Interceptor{}
		}
		return &ListInterceptorsResult{ResultType: "complete", Interceptors: i}, e
	})
}

// RegisterClient explicitly enables the draft RPC request types on a client.
func RegisterClient(c *mcp.Client, enabled bool) error {
	if !enabled {
		return fmt.Errorf("preview disabled")
	}
	if err := mcp.AddSendingCustomMethod[*EventParams, *ListEventsResult](c, "events/list"); err != nil {
		return err
	}
	if err := mcp.AddSendingCustomMethod[*EventParams, *PollEventsResult](c, "events/poll"); err != nil {
		return err
	}
	if err := mcp.AddSendingCustomMethod[*mcp.ParamsBase, *ListInterceptorsResult](c, "interceptors/list"); err != nil {
		return err
	}
	if err := mcp.AddSendingCustomMethod[*FSParams, *StatResult](c, "resources/stat"); err != nil {
		return err
	}
	for _, m := range []string{"resources/write", "resources/delete"} {
		if err := mcp.AddSendingCustomMethod[*FSParams, *ChangeResult](c, m); err != nil {
			return err
		}
	}
	return nil
}

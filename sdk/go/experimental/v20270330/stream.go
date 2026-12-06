package v20270330

import (
	"context"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"time"
)

// StreamNotification is a draft JSON-RPC notification. Callers supply the
// transport writer, allowing one stream per request without shared session state.
type StreamNotification struct {
	JSONRPC string         `json:"jsonrpc"`
	Method  string         `json:"method"`
	Params  map[string]any `json:"params"`
}

func Stream(ctx context.Context, enabled bool, id any, p EventProvider, q EventParams, heartbeat time.Duration, emit func(context.Context, StreamNotification) error) error {
	if !enabled || p == nil || emit == nil || id == nil || heartbeat <= 0 || q.Name == "" {
		return fmt.Errorf("invalid event stream")
	}
	meta := map[string]any{mcp.MetaKeySubscriptionID: id}
	if err := emit(ctx, StreamNotification{JSONRPC: "2.0", Method: "notifications/events/active", Params: map[string]any{"_meta": meta, "cursor": q.Cursor, "truncated": false, "heartbeatMs": heartbeat.Milliseconds()}}); err != nil {
		return err
	}
	seen := map[string]bool{}
	for {
		events, cursor, err := p.Poll(ctx, &q)
		if err != nil {
			return err
		}
		for _, event := range events {
			if event.Name != q.Name || seen[event.ID] {
				continue
			}
			seen[event.ID] = true
			if err = emit(ctx, StreamNotification{JSONRPC: "2.0", Method: "notifications/events/event", Params: map[string]any{"_meta": meta, "eventId": event.ID, "name": event.Name, "timestamp": event.Timestamp, "data": event.Data, "cursor": cursor}}); err != nil {
				return err
			}
		}
		q.Cursor = cursor
		timer := time.NewTimer(heartbeat)
		select {
		case <-ctx.Done():
			timer.Stop()
			return ctx.Err()
		case <-timer.C:
		}
	}
}

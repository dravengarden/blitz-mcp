package tasks

import (
	"context"
	"encoding/json"
	"github.com/modelcontextprotocol/go-sdk/jsonrpc"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

const TaskResultMeta = "io.modelcontextprotocol/tasks/result"

// PreserveTaskResults decorates a non-HTTP SDK transport so the SDK does not
// discard the standard task fields of a remote tool's alternate result.
// The HTTP client can instead use PreserveResultJSON with a response adapter.
type PreserveTaskResults struct{ mcp.Transport }

func (t PreserveTaskResults) Connect(ctx context.Context) (mcp.Connection, error) {
	c, err := t.Transport.Connect(ctx)
	if err != nil {
		return nil, err
	}
	return &taskConnection{Connection: c}, nil
}

type taskConnection struct{ mcp.Connection }

func (c *taskConnection) Read(ctx context.Context) (jsonrpc.Message, error) {
	message, err := c.Connection.Read(ctx)
	if err != nil {
		return nil, err
	}
	if response, ok := message.(*jsonrpc.Response); ok && len(response.Result) > 0 {
		if b, changed := PreserveResultJSON(response.Result); changed {
			copy := *response
			copy.Result = b
			return &copy, nil
		}
	}
	return message, nil
}

// PreserveResultJSON projects task fields into metadata before SDK decoding.
func PreserveResultJSON(raw json.RawMessage) (json.RawMessage, bool) {
	var result map[string]json.RawMessage
	if json.Unmarshal(raw, &result) != nil || string(result["resultType"]) != `"task"` {
		return raw, false
	}
	var task Created
	if json.Unmarshal(raw, &task) != nil || task.ID == "" {
		return raw, false
	}
	meta := map[string]any{}
	if result["_meta"] != nil && json.Unmarshal(result["_meta"], &meta) != nil {
		return raw, false
	}
	if meta == nil {
		meta = map[string]any{}
	}
	meta[TaskIDMeta] = task.ID
	meta[TaskResultMeta] = task
	b, err := json.Marshal(meta)
	if err != nil {
		return raw, false
	}
	result["_meta"] = b
	b, err = json.Marshal(result)
	if err != nil {
		return raw, false
	}
	return b, true
}

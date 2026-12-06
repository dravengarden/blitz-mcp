package client

import (
	"context"
	"encoding/json"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/discovery"
	"github.com/dravengarden/blitz-mcp/sdk/go/skills"
	"github.com/dravengarden/blitz-mcp/sdk/go/tasks"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"net/http"
	"time"
)

func ListSkills(ctx context.Context, s *mcp.ClientSession) (*skills.ListResult, error) {
	return mcp.CallCustomMethod[*skills.Params, *skills.ListResult](ctx, s, "skills/list", &skills.Params{})
}
func ReadDirectory(ctx context.Context, s *mcp.ClientSession, uri string) (*skills.DirectoryResult, error) {
	return mcp.CallCustomMethod[*skills.Params, *skills.DirectoryResult](ctx, s, "resources/directory/read", &skills.Params{URI: uri})
}
func ReadLink(ctx context.Context, s *mcp.ClientSession, link *mcp.ResourceLink) (*mcp.ReadResourceResult, error) {
	if link == nil || link.URI == "" {
		return nil, fmt.Errorf("invalid link")
	}
	return s.ReadResource(ctx, &mcp.ReadResourceParams{URI: link.URI})
}
func GetTask(ctx context.Context, s *mcp.ClientSession, id string) (*tasks.GetResult[any], error) {
	return mcp.CallCustomMethod[*tasks.Params, *tasks.GetResult[any]](ctx, s, "tasks/get", &tasks.Params{ID: id})
}
func CancelTask(ctx context.Context, s *mcp.ClientSession, id string) error {
	_, err := mcp.CallCustomMethod[*tasks.Params, *tasks.Ack](ctx, s, "tasks/cancel", &tasks.Params{ID: id})
	return err
}
func UpdateTask(ctx context.Context, s *mcp.ClientSession, id string, responses map[string]any) error {
	_, err := mcp.CallCustomMethod[*tasks.Params, *tasks.Ack](ctx, s, "tasks/update", &tasks.Params{ID: id, InputResponses: responses})
	return err
}
func WaitTask(ctx context.Context, s *mcp.ClientSession, id string, interval time.Duration) (*tasks.GetResult[any], error) {
	if interval <= 0 {
		return nil, fmt.Errorf("invalid poll interval")
	}
	for {
		r, err := GetTask(ctx, s, id)
		if err != nil {
			return nil, err
		}
		if r.Status != "working" {
			return r, nil
		}
		timer := time.NewTimer(interval)
		select {
		case <-ctx.Done():
			timer.Stop()
			return nil, ctx.Err()
		case <-timer.C:
		}
	}
}

// TaskID extracts the task identifier from the extension's metadata projection.
func TaskID(r *mcp.CallToolResult) (string, bool) {
	if r == nil {
		return "", false
	}
	id, ok := r.Meta[tasks.TaskIDMeta].(string)
	return id, ok && id != ""
}

// HTTPTransport composes native Streamable HTTP with task result preservation and extension routing headers.
func HTTPTransport(endpoint string, httpClient *http.Client) *mcp.StreamableClientTransport {
	if httpClient == nil {
		httpClient = &http.Client{}
	}
	copy := *httpClient
	copy.Transport = tasks.HTTPResultTransport{Base: discovery.MirrorTransport{Base: copy.Transport}}
	return &mcp.StreamableClientTransport{Endpoint: endpoint, HTTPClient: &copy}
}
func CreatedTask(r *mcp.CallToolResult) (tasks.Created, bool) {
	var task tasks.Created
	if r == nil {
		return task, false
	}
	v, ok := r.Meta[tasks.TaskResultMeta]
	if !ok {
		return task, false
	}
	b, err := json.Marshal(v)
	if err != nil {
		return task, false
	}
	err = json.Unmarshal(b, &task)
	return task, err == nil && task.ID != ""
}

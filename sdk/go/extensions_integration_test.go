package blitz_test

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"
	"testing/fstest"
	"time"

	"github.com/dravengarden/blitz-mcp/sdk/go/client"
	"github.com/dravengarden/blitz-mcp/sdk/go/mrtr"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/dravengarden/blitz-mcp/sdk/go/resources"
	"github.com/dravengarden/blitz-mcp/sdk/go/skills"
	"github.com/dravengarden/blitz-mcp/sdk/go/tasks"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

func TestExtensionsHTTP(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	caps := &mcp.ServerCapabilities{}
	caps.AddExtension(skills.Extension, map[string]any{"directoryRead": true})
	caps.AddExtension(tasks.Extension, nil)
	s := protocol.NewServer("test", "1", caps)
	p := skills.FSProvider{Base: "skill://demo", FS: fstest.MapFS{"SKILL.md": &fstest.MapFile{Data: []byte("---\nname: demo\ndescription: Sample\n---\n")}, "guide.txt": &fstest.MapFile{Data: []byte("Sample guide")}}}
	if err := skills.Register(s, p); err != nil {
		t.Fatal(err)
	}
	if err := skills.RegisterDirectory(s, p, 1000); err != nil {
		t.Fatal(err)
	}
	if err := resources.RegisterOverflow(s, &resources.MemoryStore{}, 128, time.Minute, func(context.Context) (string, error) { return "test", nil }); err != nil {
		t.Fatal(err)
	}
	protocol.AddTool(s, &mcp.Tool{Name: "big"}, func(_ context.Context, _ *mcp.CallToolRequest, _ echo) (*mcp.CallToolResult, echo, error) {
		return nil, echo{Text: strings.Repeat("example", 100)}, nil
	})
	s.AddTool(&mcp.Tool{Name: "form", InputSchema: map[string]any{"type": "object"}}, func(_ context.Context, r *mcp.CallToolRequest) (*mcp.CallToolResult, error) {
		if r.Params.RequestState == "" {
			return mrtr.Form("choice", "Sample?", "sample-state", map[string]any{"type": "object", "properties": map[string]any{"name": map[string]any{"type": "string"}}})
		}
		return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: "accepted"}}}, nil
	})
	store := &tasks.Memory[any]{}
	if err := tasks.Register(s, store, func(context.Context, string) bool { return true }); err != nil {
		t.Fatal(err)
	}
	s.AddTool(&mcp.Tool{Name: "task", InputSchema: map[string]any{"type": "object"}}, func(context.Context, *mcp.CallToolRequest) (*mcp.CallToolResult, error) { return nil, context.Canceled })
	s.AddReceivingMiddleware(tasks.CreationMiddleware("task", func(ctx context.Context, r *mcp.CallToolRequest) (*tasks.Created, error) {
		return tasks.Create(ctx, store, r.ClientCapabilities(), tasks.Task[any]{ID: "sample", Status: "working"})
	}))
	hs := httptest.NewServer(mcp.NewStreamableHTTPHandler(func(*http.Request) *mcp.Server { return s }, &mcp.StreamableHTTPOptions{Stateless: true}))
	defer hs.Close()
	c, e := client.NewWithOptions("test", "1", client.Options{Skills: true, Directory: true, Tasks: true, MCP: mcp.ClientOptions{MultiRoundTrip: &mcp.MultiRoundTripOptions{Disabled: true}}})
	if e != nil {
		t.Fatal(e)
	}
	cs, e := c.Connect(ctx, client.HTTPTransport(hs.URL, nil), &mcp.ClientSessionOptions{ProtocolVersion: protocol.Version})
	if e != nil {
		t.Fatal(e)
	}
	defer func() { _ = cs.Close() }()
	list, e := client.ListSkills(ctx, cs)
	if e != nil || len(list.Skills) != 1 {
		t.Fatalf("skills list: %v", e)
	}
	entry, e := client.GetSkill(ctx, cs, list.Skills[0].URI)
	if e != nil {
		t.Fatal(e)
	}
	b, e := client.ReadVerified(ctx, cs, entry, "skill://demo/guide.txt")
	if e != nil || string(b) != "Sample guide" {
		t.Fatalf("verified read: %s %v", b, e)
	}
	dir, e := client.ReadDirectory(ctx, cs, "skill://demo")
	if e != nil || len(dir.Resources) != 2 {
		t.Fatalf("directory: %v", e)
	}
	result, e := cs.CallTool(ctx, &mcp.CallToolParams{Name: "big", Arguments: echo{}})
	if e != nil {
		t.Fatal(e)
	}
	if len(result.Content) != 1 {
		t.Fatal("missing overflow link")
	}
	link, ok := result.Content[0].(*mcp.ResourceLink)
	if !ok {
		t.Fatalf("unexpected %T", result.Content[0])
	}
	full, e := client.ReadLink(ctx, cs, link)
	if e != nil || !strings.Contains(full.Contents[0].Text, "resultType") {
		t.Fatalf("overflow read: %v", e)
	}
	result, e = mrtr.Call(ctx, cs, mcp.CallToolParams{Name: "form"}, 3, func(_ context.Context, requests mcp.InputRequestMap) (mcp.InputResponseMap, error) {
		if len(requests) != 1 {
			t.Fatal("missing request")
		}
		return mcp.InputResponseMap{"choice": &mcp.ElicitResult{Action: "accept", Content: map[string]any{"name": "sample"}}}, nil
	})
	if e != nil || result.NeedsInput() {
		t.Fatalf("MRTR: %v", e)
	}
	result, e = cs.CallTool(ctx, &mcp.CallToolParams{Name: "task"})
	if e != nil || !tasks.IsCreated(result) {
		t.Fatalf("create task: %v", e)
	}
	created, ok := client.CreatedTask(result)
	if !ok || created.ID != "sample" {
		t.Fatal("task fields lost")
	}
	id, ok := client.TaskID(result)
	if !ok || id != "sample" {
		t.Fatalf("task id: %q", id)
	}
	task, e := client.GetTask(ctx, cs, id)
	if e != nil || task.Status != "working" {
		t.Fatalf("get task: %v", e)
	}
	if e = client.CancelTask(ctx, cs, id); e != nil {
		t.Fatal(e)
	}
	task, e = client.GetTask(ctx, cs, id)
	if e != nil || !task.CancelRequested {
		t.Fatalf("cancel task: %v", e)
	}
}
func TestSQLiteDurability(t *testing.T) {
	ctx := context.Background()
	path := filepath.Join(t.TempDir(), "tasks.db")
	store, e := tasks.OpenSQLite[string](ctx, path)
	if e != nil {
		t.Fatal(e)
	}
	if e = store.Create(ctx, tasks.Task[string]{ID: "sample", Status: "working"}); e != nil {
		t.Fatal(e)
	}
	_, e = store.Update(ctx, "sample", func(task tasks.Task[string]) (tasks.Task[string], error) { return tasks.Transition(task, "cancel") })
	if e != nil {
		t.Fatal(e)
	}
	if e = store.Close(); e != nil {
		t.Fatal(e)
	}
	store, e = tasks.OpenSQLite[string](ctx, path)
	if e != nil {
		t.Fatal(e)
	}
	defer func() { _ = store.Close() }()
	task, e := store.Get(ctx, "sample")
	if e != nil || !task.CancelRequested {
		t.Fatalf("durability: %v", e)
	}
	_, e = store.Update(ctx, "sample", func(task tasks.Task[string]) (tasks.Task[string], error) {
		return tasks.Transition(task, "acknowledge")
	})
	if e != nil {
		t.Fatal(e)
	}
	_, e = store.Update(ctx, "sample", func(task tasks.Task[string]) (tasks.Task[string], error) { task.Status = "working"; return task, nil })
	if e == nil {
		t.Fatal("terminal task resurrected")
	}
}
func TestCacheIsolation(t *testing.T) {
	ctx := context.Background()
	now := time.Now()
	var c resources.Cache[string]
	if e := c.Put(ctx, "key", "tenant-a", "private", time.Second, now, "sample"); e != nil {
		t.Fatal(e)
	}
	if _, ok := c.Get(ctx, "key", "tenant-b", now); ok {
		t.Fatal("private cache shared")
	}
	if value, ok := c.Get(ctx, "key", "tenant-a", now); !ok || value != "sample" {
		t.Fatal("cache miss")
	}
	if _, ok := c.Get(ctx, "key", "tenant-a", now.Add(time.Second)); ok {
		t.Fatal("expired cache")
	}
}

func TestSubscription(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	s := protocol.NewServerWithOptions("test", "1", mcp.ServerOptions{Capabilities: &mcp.ServerCapabilities{Resources: &mcp.ResourceCapabilities{Subscribe: true, ListChanged: true}}, SubscribeHandler: func(_ context.Context, r *mcp.SubscribeRequest) error {
		if r.Params.URI != "mem://samples/one" {
			return fmt.Errorf("not found")
		}
		return nil
	}, UnsubscribeHandler: func(context.Context, *mcp.UnsubscribeRequest) error { return nil }})
	s.AddResource(&mcp.Resource{URI: "mem://samples/one", Name: "one"}, func(context.Context, *mcp.ReadResourceRequest) (*mcp.ReadResourceResult, error) {
		return &mcp.ReadResourceResult{Contents: []*mcp.ResourceContents{{URI: "mem://samples/one", Text: "sample"}}}, nil
	})
	received := make(chan string, 4)
	c, e := client.NewWithOptions("test", "1", client.Options{MCP: mcp.ClientOptions{ResourceUpdatedHandler: func(_ context.Context, r *mcp.ResourceUpdatedNotificationRequest) {
		if resources.SubscriptionMeta(r.Params) != nil {
			select {
			case received <- r.Params.URI:
			default:
			}
		}
	}}})
	if e != nil {
		t.Fatal(e)
	}
	a, b := mcp.NewInMemoryTransports()
	server, e := s.Connect(ctx, a, nil)
	if e != nil {
		t.Fatal(e)
	}
	defer func() { _ = server.Close() }()
	cs, e := client.Connect(ctx, c, b)
	if e != nil {
		t.Fatal(e)
	}
	defer func() { _ = cs.Close() }()
	if e = cs.Subscribe(ctx, &mcp.SubscribeParams{URI: "mem://samples/one"}); e != nil {
		t.Fatal(e)
	}
	// Subscribe starts a long-lived stream; allow the server to acknowledge
	// before requiring delivery. Repeated updates also exercise correlation.
	timer := time.NewTicker(20 * time.Millisecond)
	defer timer.Stop()
	for {
		select {
		case uri := <-received:
			if uri != "mem://samples/one" {
				t.Fatalf("unexpected URI: %s", uri)
			}
			return
		case <-timer.C:
			if e = s.ResourceUpdated(ctx, &mcp.ResourceUpdatedNotificationParams{URI: "mem://samples/unrelated"}); e != nil {
				t.Fatal(e)
			}
			if e = s.ResourceUpdated(ctx, &mcp.ResourceUpdatedNotificationParams{URI: "mem://samples/one"}); e != nil {
				t.Fatal(e)
			}
		case <-ctx.Done():
			t.Fatal("subscription did not receive correlated event")
		}
	}
}

func TestApprovalInvalidation(t *testing.T) {
	ctx := context.Background()
	p := fstest.MapFS{"SKILL.md": &fstest.MapFile{Data: []byte("---\nname: demo\ndescription: Sample\n---\n")}, "guide": &fstest.MapFile{Data: []byte("one")}}
	entry, e := skills.Manifest(ctx, p, "skill://demo")
	if e != nil {
		t.Fatal(e)
	}
	var approvals client.Approvals
	if e = approvals.Approve(ctx, "https://example.test/mcp", entry); e != nil {
		t.Fatal(e)
	}
	if !approvals.Valid(ctx, "https://example.test/mcp", entry) || approvals.Valid(ctx, "https://other.example.test/mcp", entry) {
		t.Fatal("approval origin binding")
	}
	p["guide"] = &fstest.MapFile{Data: []byte("two")}
	changed, e := skills.Manifest(ctx, p, "skill://demo")
	if e != nil {
		t.Fatal(e)
	}
	if approvals.Valid(ctx, "https://example.test/mcp", changed) || approvals.Valid(ctx, "https://example.test/mcp", entry) {
		t.Fatal("stale approval accepted")
	}
}
func TestAEAD(t *testing.T) {
	codec, e := mrtr.NewAEADCodec(make([]byte, 32))
	if e != nil {
		t.Fatal(e)
	}
	now := time.UnixMilli(1000)
	claims := mrtr.Claims{Principal: "tenant-a", Method: "tools/call", Name: "echo", IssuedAtMs: 1000, ExpiresAtMs: 2000}
	token, e := codec.Encode(claims)
	if e != nil {
		t.Fatal(e)
	}
	got, e := codec.Decode(token, claims.Principal, claims.Method, claims.Name, now)
	if e != nil || got != claims {
		t.Fatalf("decode: %v", e)
	}
	if _, e = codec.Decode(token, "tenant-b", claims.Method, claims.Name, now); e == nil {
		t.Fatal("accepted another caller")
	}
	if _, e = codec.Decode(token, claims.Principal, claims.Method, claims.Name, time.UnixMilli(2000)); e == nil {
		t.Fatal("accepted expired token")
	}
	if _, e = codec.Decode(token+"A", claims.Principal, claims.Method, claims.Name, now); e == nil {
		t.Fatal("accepted tampered token")
	}
}
func TestCanonicalSubset(t *testing.T) {
	b, e := protocol.CanonicalJSON(json.RawMessage(`{"z":"\u2028<>&","a":-0}`))
	if e != nil || string(b) != "{\"a\":0,\"z\":\"\u2028<>&\"}" {
		t.Fatalf("canonical: %s %v", b, e)
	}
	for _, raw := range []string{`{"a":1,"a":2}`, `{"a":1.5}`, `{"a":1e2}`, `{"a":9007199254740992}`, `{"é":1}`} {
		if _, e = protocol.CanonicalJSON(json.RawMessage(raw)); e == nil {
			t.Fatalf("accepted noncanonical subset: %s", raw)
		}
	}
}

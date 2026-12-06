package main

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"flag"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/exec"
	"strings"
	"testing/fstest"
	"time"

	"github.com/dravengarden/blitz-mcp/sdk/go/client"
	"github.com/dravengarden/blitz-mcp/sdk/go/discovery"
	"github.com/dravengarden/blitz-mcp/sdk/go/experimental/v20270330"
	"github.com/dravengarden/blitz-mcp/sdk/go/mrtr"
	"github.com/dravengarden/blitz-mcp/sdk/go/observability"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/dravengarden/blitz-mcp/sdk/go/resources"
	"github.com/dravengarden/blitz-mcp/sdk/go/skills"
	"github.com/dravengarden/blitz-mcp/sdk/go/tasks"
	"github.com/dravengarden/blitz-mcp/sdk/go/ui"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

type Echo struct {
	Text string `json:"text"`
}

func server(preview bool) (*mcp.Server, error) {
	caps := &mcp.ServerCapabilities{Resources: &mcp.ResourceCapabilities{Subscribe: true, ListChanged: true}}
	caps.AddExtension(skills.Extension, map[string]any{"directoryRead": true})
	caps.AddExtension(tasks.Extension, nil)
	caps.AddExtension("io.modelcontextprotocol/ui", nil)
	if preview {
		names := []string{"io.modelcontextprotocol/files", "io.modelcontextprotocol/events", "io.modelcontextprotocol/interceptors", "io.modelcontextprotocol/variants", "io.modelcontextprotocol/filesystems"}
		for _, n := range v20270330.Negotiate(true, names, names) {
			caps.AddExtension(n, nil)
		}
	}
	s := protocol.NewServerWithOptions("blitz-interop", "2.0.0", mcp.ServerOptions{Capabilities: caps, SubscribeHandler: func(_ context.Context, r *mcp.SubscribeRequest) error {
		if r.Params.URI != "mem://samples/notes.txt" {
			return fmt.Errorf("not found")
		}
		return nil
	}, UnsubscribeHandler: func(context.Context, *mcp.UnsubscribeRequest) error { return nil }})
	s.AddReceivingMiddleware(discovery.BudgetMiddleware(64<<10), observability.Receiving)
	if preview {
		s.AddReceivingMiddleware(protocol.RequireExtensions(v20270330.Methods()))
		if err := v20270330.RegisterFilesystem(s, true, &v20270330.Filesystem{Root: "mem://samples/files", MaxBytes: 1 << 20}, func(context.Context, string, string) bool { return true }); err != nil {
			return nil, err
		}
		if err := v20270330.RegisterEvents(s, true, sampleEvents{}); err != nil {
			return nil, err
		}
		if err := v20270330.RegisterInterceptors(s, true, func(context.Context) ([]v20270330.Interceptor, error) { return []v20270330.Interceptor{}, nil }); err != nil {
			return nil, err
		}
	}
	protocol.AddTool(s, &mcp.Tool{Name: "echo"}, func(_ context.Context, _ *mcp.CallToolRequest, in Echo) (*mcp.CallToolResult, Echo, error) {
		return nil, in, nil
	})
	protocol.AddTool(s, &mcp.Tool{Name: "overflow"}, func(_ context.Context, _ *mcp.CallToolRequest, _ Echo) (*mcp.CallToolResult, Echo, error) {
		return nil, Echo{Text: strings.Repeat("Sample report. ", 256)}, nil
	})
	source := fstest.MapFS{"SKILL.md": &fstest.MapFile{Data: []byte("---\nname: demo\ndescription: Sample notes\n---\n# Demo\n")}, "notes.txt": &fstest.MapFile{Data: []byte("Sample notes")}}
	p := skills.FSProvider{FS: source, Base: "skill://demo"}
	if err := skills.Register(s, p); err != nil {
		return nil, err
	}
	if err := skills.RegisterDirectory(s, p, 1000); err != nil {
		return nil, err
	}
	resources.RegisterFS(s, &mcp.Resource{URI: "mem://samples/notes.txt", Name: "Notes", MIMEType: "text/plain"}, source, "notes.txt", 1024, mcp.Cacheable{TTLMs: 1000, CacheScope: "public"})
	if err := resources.RegisterOverflow(s, &resources.MemoryStore{}, 1024, time.Minute, func(context.Context) (string, error) { return "synthetic", nil }); err != nil {
		return nil, err
	}
	t := &mcp.Tool{Name: "app", InputSchema: map[string]any{"type": "object"}}
	if err := ui.Bind(t, "ui://samples/report.html"); err != nil {
		return nil, err
	}
	if err := ui.Register(s, "ui://samples/report.html", "<html><body>Sample report</body></html>", map[string]any{"connectDomains": []string{}, "resourceDomains": []string{}, "frameDomains": []string{}, "baseUriDomains": []string{}}); err != nil {
		return nil, err
	}
	s.AddTool(t, func(context.Context, *mcp.CallToolRequest) (*mcp.CallToolResult, error) {
		return ui.Summary(map[string]any{"count": 1}, 256)
	})
	var key [32]byte
	if _, err := rand.Read(key[:]); err != nil {
		return nil, err
	}
	codec, err := mrtr.NewCodec(key[:])
	if err != nil {
		return nil, err
	}
	s.AddTool(&mcp.Tool{Name: "confirm", InputSchema: map[string]any{"type": "object"}}, func(_ context.Context, r *mcp.CallToolRequest) (*mcp.CallToolResult, error) {
		if r.Params.RequestState == "" {
			now := time.Now()
			state, err := codec.Encode(mrtr.Claims{Principal: "synthetic", Method: "tools/call", Name: "confirm", IssuedAtMs: now.UnixMilli(), ExpiresAtMs: now.Add(time.Minute).UnixMilli()})
			if err != nil {
				return nil, err
			}
			return mrtr.Form("choice", "Confirm sample?", state, map[string]any{"type": "object", "properties": map[string]any{"approved": map[string]any{"type": "boolean"}}})
		}
		if _, err := codec.Decode(r.Params.RequestState, "synthetic", "tools/call", "confirm", time.Now()); err != nil {
			return nil, err
		}
		response, ok := r.Params.InputResponses["choice"].(*mcp.ElicitResult)
		if !ok || response.Action != "accept" {
			return nil, fmt.Errorf("confirmation declined")
		}
		return ui.Summary(map[string]any{"confirmed": response.Content["approved"] == true}, 256)
	})
	store := &tasks.Memory[any]{}
	if err := tasks.Register(s, store, func(context.Context, string) bool { return true }); err != nil {
		return nil, err
	}
	s.AddTool(&mcp.Tool{Name: "start_task", InputSchema: map[string]any{"type": "object"}}, func(context.Context, *mcp.CallToolRequest) (*mcp.CallToolResult, error) {
		return nil, fmt.Errorf("task capability required")
	})
	s.AddReceivingMiddleware(tasks.CreationMiddleware("start_task", func(ctx context.Context, r *mcp.CallToolRequest) (*tasks.Created, error) {
		var id [16]byte
		if _, err := rand.Read(id[:]); err != nil {
			return nil, err
		}
		return tasks.Create(ctx, store, r.ClientCapabilities(), tasks.Task[any]{ID: fmt.Sprintf("%x", id), Status: "working"})
	}))
	if preview {
		s.AddTool(&mcp.Tool{Name: "upload_sample", InputSchema: map[string]any{"type": "object", "properties": map[string]any{"files": map[string]any{"type": "array"}}}}, func(context.Context, *mcp.CallToolRequest) (*mcp.CallToolResult, error) {
			return nil, fmt.Errorf("preview upload capability required")
		})
		s.AddReceivingMiddleware(func(next mcp.MethodHandler) mcp.MethodHandler {
			return func(ctx context.Context, method string, r mcp.Request) (mcp.Result, error) {
				if request, ok := r.(*mcp.CallToolRequest); ok && method == "tools/call" && request.Params.Name == "upload_sample" {
					caps := request.ClientCapabilities()
					if caps == nil {
						return nil, fmt.Errorf("missing upload capability")
					}
					if _, ok := caps.Extensions["io.modelcontextprotocol/files"]; !ok {
						return nil, fmt.Errorf("missing upload capability")
					}
					var args struct {
						Files []v20270330.FileInput `json:"files"`
					}
					if err := json.Unmarshal(request.Params.Arguments, &args); err != nil {
						return nil, err
					}
					ids, err := v20270330.UploadPlan(args.Files, 1<<20, true)
					if err != nil {
						return nil, err
					}
					if len(ids) == 0 {
						return &mcp.CallToolResult{StructuredContent: map[string]any{"files": len(args.Files)}}, nil
					}
					targets := make([]v20270330.UploadTarget, 0, len(ids))
					for _, id := range ids {
						targets = append(targets, v20270330.UploadTarget{FileID: id, URL: "https://example.test/upload", Method: "PUT", Credentials: "omit"})
					}
					return v20270330.NewUploadRequired(targets, "synthetic-upload-state")
				}
				return next(ctx, method, r)
			}
		})
	}

	return s, nil
}
func run() error {
	mode := flag.String("mode", "server", "server or client")
	transport := flag.String("transport", "stdio", "stdio or http")
	addr := flag.String("addr", "127.0.0.1:8080", "HTTP listen address")
	endpoint := flag.String("endpoint", "http://127.0.0.1:8080/mcp", "HTTP endpoint")
	preview := flag.Bool("preview", false, "opt in to draft extension helpers")
	tool := flag.String("tool", "echo", "tool for client mode")
	message := flag.String("text", "hello", "echo text")
	method := flag.String("method", "tools/call", "MCP method")
	params := flag.String("params", "", "JSON parameters")
	target := flag.String("uri", "skill://demo/SKILL.md", "resource or skill URI")
	flag.Parse()
	ctx := context.Background()
	if *mode == "client" {
		options := client.Options{Skills: true, Directory: true, Tasks: true, MCP: mcp.ClientOptions{ElicitationHandler: func(_ context.Context, _ *mcp.ElicitRequest) (*mcp.ElicitResult, error) {
			return &mcp.ElicitResult{Action: "accept", Content: map[string]any{"approved": true}}, nil
		}}}
		if *preview {
			options.MCP.Capabilities = &mcp.ClientCapabilities{}
			for _, n := range []string{"io.modelcontextprotocol/files", "io.modelcontextprotocol/events", "io.modelcontextprotocol/interceptors", "io.modelcontextprotocol/variants", "io.modelcontextprotocol/filesystems"} {
				options.MCP.Capabilities.AddExtension(n, nil)
			}
		}
		c, err := client.NewWithOptions("blitz-interop", "2.0.0", options)
		if err != nil {
			return err
		}
		if *preview {
			if err = v20270330.RegisterClient(c, true); err != nil {
				return err
			}
		}
		var tr mcp.Transport
		switch *transport {
		case "http":
			tr = client.HTTPTransport(*endpoint, nil)
		case "stdio":
			exe, err := os.Executable()
			if err != nil {
				return err
			}
			args := []string{"-mode=server", "-transport=stdio"}
			if *preview {
				args = append(args, "-preview")
			}
			tr = tasks.PreserveTaskResults{Transport: &mcp.CommandTransport{Command: exec.CommandContext(ctx, exe, args...)}}
		default:
			return fmt.Errorf("invalid transport")
		}
		cs, err := client.Connect(ctx, c, tr)
		if err != nil {
			return err
		}
		defer func() { _ = cs.Close() }()
		var result any
		switch *method {
		case "tools/call":
			var p mcp.CallToolParams
			if *params != "" {
				if err = json.Unmarshal([]byte(*params), &p); err != nil {
					return err
				}
			} else {
				p = mcp.CallToolParams{Name: *tool, Arguments: map[string]any{"text": *message}}
			}
			r, callErr := cs.CallTool(ctx, &p)
			err = callErr
			result = r
			if created, ok := client.CreatedTask(r); ok {
				result = created
			}
		case "tools/list":
			result, err = cs.ListTools(ctx, &mcp.ListToolsParams{})
		case "server/discover":
			result, err = cs.Discover(ctx, &mcp.DiscoverParams{})
		case "skills/list":
			result, err = client.ListSkills(ctx, cs)
		case "skills/get":
			result, err = client.GetSkill(ctx, cs, *target)
		case "resources/read":
			result, err = cs.ReadResource(ctx, &mcp.ReadResourceParams{URI: *target})
		case "resources/list":
			result, err = cs.ListResources(ctx, &mcp.ListResourcesParams{})
		case "resources/directory/read":
			result, err = client.ReadDirectory(ctx, cs, *target)
		case "tasks/get":
			result, err = client.GetTask(ctx, cs, *target)
		case "tasks/cancel":
			err = client.CancelTask(ctx, cs, *target)
			result = map[string]any{"resultType": "complete"}
		case "tasks/update":
			var p tasks.Params
			if err = json.Unmarshal([]byte(*params), &p); err != nil {
				return err
			}
			err = client.UpdateTask(ctx, cs, p.ID, p.InputResponses)
			result = map[string]any{"resultType": "complete"}
		case "events/list":
			result, err = mcp.CallCustomMethod[*v20270330.EventParams, *v20270330.ListEventsResult](ctx, cs, *method, &v20270330.EventParams{})
		case "events/poll":
			var p v20270330.EventParams
			if *params != "" {
				if err = json.Unmarshal([]byte(*params), &p); err != nil {
					return err
				}
			}
			result, err = mcp.CallCustomMethod[*v20270330.EventParams, *v20270330.PollEventsResult](ctx, cs, *method, &p)
		case "interceptors/list":
			result, err = mcp.CallCustomMethod[*mcp.ParamsBase, *v20270330.ListInterceptorsResult](ctx, cs, *method, &mcp.ParamsBase{})
		case "resources/stat":
			result, err = mcp.CallCustomMethod[*v20270330.FSParams, *v20270330.StatResult](ctx, cs, *method, &v20270330.FSParams{URI: *target})
		case "resources/write", "resources/delete":
			var p v20270330.FSParams
			if err = json.Unmarshal([]byte(*params), &p); err != nil {
				return err
			}
			result, err = mcp.CallCustomMethod[*v20270330.FSParams, *v20270330.ChangeResult](ctx, cs, *method, &p)
		default:
			return fmt.Errorf("unsupported method")
		}
		if err != nil {
			return err
		}
		b, err := protocol.CompactJSON(result)
		if err != nil {
			return err
		}
		fmt.Println(string(b))
		return nil
	}
	if *mode != "server" {
		return fmt.Errorf("invalid mode")
	}
	s, err := server(*preview)
	if err != nil {
		return err
	}
	if *transport == "stdio" {
		return s.Run(ctx, &mcp.StdioTransport{})
	}
	if *transport != "http" {
		return fmt.Errorf("invalid transport")
	}
	mux := http.NewServeMux()
	mux.Handle("/mcp", mcp.NewStreamableHTTPHandler(func(*http.Request) *mcp.Server { return s }, &mcp.StreamableHTTPOptions{Stateless: true}))
	card := discovery.ServerCard{Schema: discovery.CardSchema, Name: "example.test/blitz-interop", Version: "2.0.0", Description: "Synthetic interop server", Remotes: []discovery.Remote{{Type: "streamable-http", URL: "https://example.test/mcp", SupportedVersions: []string{protocol.Version}}}}
	if err := discovery.Mount(mux, "/mcp", card, discovery.AICatalog{Version: "1.0", Entries: []discovery.CatalogEntry{{Identifier: "urn:air:example.test:mcp:blitz", Type: "application/mcp-server-card+json", Data: &card}}}); err != nil {
		return err
	}
	httpServer := &http.Server{Addr: *addr, Handler: mux, ReadHeaderTimeout: 5 * time.Second}
	return httpServer.ListenAndServe()
}
func main() {
	if err := run(); err != nil {
		log.Print(err)
		os.Exit(1)
	}
}

type sampleEvents struct{}

func (sampleEvents) List(context.Context, *v20270330.EventParams) ([]v20270330.EventType, string, error) {
	return []v20270330.EventType{{Name: "notes.updated", Description: "Sample update", Delivery: []string{"poll"}, InputSchema: map[string]any{"type": "object"}, PayloadSchema: map[string]any{"type": "object"}}}, "", nil
}
func (sampleEvents) Poll(context.Context, *v20270330.EventParams) ([]v20270330.Event, *string, error) {
	return []v20270330.Event{}, nil, nil
}

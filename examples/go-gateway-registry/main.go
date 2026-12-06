// A loopback-only MCP gateway with a public synthetic inventory feed.
package main

import (
	"context"
	"embed"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io/fs"
	"log"
	"net"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"sync/atomic"
	"syscall"
	"time"

	"github.com/dravengarden/blitz-mcp/sdk/go/discovery"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/dravengarden/blitz-mcp/sdk/go/skills"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"golang.org/x/time/rate"
)

const stockURI = "mem://gateway/inventory"
const refreshTool = "refresh_stock"
const maxBody = 64 << 10

//go:embed skills server.json
var assets embed.FS

type stockView struct {
	Item     string `json:"item"`
	Revision uint64 `json:"revision"`
	Units    int    `json:"units"`
}

type emptyInput struct{}

func view(revision uint64) stockView {
	return stockView{Item: "sample-widget", Revision: revision, Units: 20 + int(revision%5)}
}

func newInventoryServer(registry discovery.RegistryServer) (*mcp.Server, error) {
	caps := &mcp.ServerCapabilities{
		Resources: &mcp.ResourceCapabilities{Subscribe: true},
	}
	caps.AddExtension(skills.Extension, map[string]any{"directoryRead": true})
	s := protocol.NewServerWithOptions(registry.Name, registry.Version, mcp.ServerOptions{
		Capabilities: caps,
		SubscribeHandler: func(_ context.Context, req *mcp.SubscribeRequest) error {
			if req.Params.URI != stockURI {
				return errors.New("resource subscription not available")
			}
			return nil
		},
		UnsubscribeHandler: func(context.Context, *mcp.UnsubscribeRequest) error { return nil },
	})
	s.AddReceivingMiddleware(discovery.BudgetMiddleware(8192))
	tree, err := fs.Sub(assets, "skills")
	if err != nil {
		return nil, err
	}
	catalog := skills.Catalog{{Provider: skills.FSProvider{FS: tree, Base: "skill://gateway"}}}
	if err := skills.RegisterWithTTL(s, catalog, 60000); err != nil {
		return nil, err
	}
	if err := skills.RegisterDirectory(s, catalog, 60000); err != nil {
		return nil, err
	}

	var revision atomic.Uint64
	s.AddResource(&mcp.Resource{URI: stockURI, Name: "Synthetic inventory", MIMEType: "application/json"},
		func(ctx context.Context, _ *mcp.ReadResourceRequest) (*mcp.ReadResourceResult, error) {
			if err := ctx.Err(); err != nil {
				return nil, err
			}
			body, err := json.Marshal(view(revision.Load()))
			if err != nil {
				return nil, err
			}
			return &mcp.ReadResourceResult{
				Cacheable: mcp.Cacheable{TTLMs: 0, CacheScope: "private"},
				Contents:  []*mcp.ResourceContents{{URI: stockURI, Text: string(body), MIMEType: "application/json"}},
			}, nil
		})
	destructive, openWorld, idempotent := false, false, false
	protocol.AddTool(s, &mcp.Tool{
		Name:        refreshTool,
		Description: "Advance the local synthetic inventory revision and notify subscribers.",
		Annotations: &mcp.ToolAnnotations{
			ReadOnlyHint: false, DestructiveHint: &destructive, OpenWorldHint: &openWorld, IdempotentHint: idempotent,
		},
	}, func(ctx context.Context, _ *mcp.CallToolRequest, _ emptyInput) (*mcp.CallToolResult, stockView, error) {
		if err := ctx.Err(); err != nil {
			return nil, stockView{}, err
		}
		updated := view(revision.Add(1))
		// Commit the version before notifying. The SDK filters subscriptions and
		// stamps the matching listen ID. No user-supplied destination is used.
		if err := s.ResourceUpdated(ctx, &mcp.ResourceUpdatedNotificationParams{URI: stockURI}); err != nil {
			return nil, updated, err
		}
		return nil, updated, nil
	})
	return s, nil
}

// Lanes are a finite set of local backends/policies. Never allocate per
// arbitrary Mcp-Name, URI, IP address or caller-supplied identity.
type limits struct {
	catalog, reads, refresh, streams *rate.Limiter
}

func defaultLimits() limits {
	return limits{
		catalog: rate.NewLimiter(20, 40),
		reads:   rate.NewLimiter(20, 40),
		refresh: rate.NewLimiter(1, 2),
		streams: rate.NewLimiter(4, 8),
	}
}

func rateLimited(lane string, limiter *rate.Limiter, next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		// A bounded diagnostic header, not an MCP protocol field.
		w.Header().Set("X-Example-Lane", lane)
		if !limiter.Allow() {
			w.Header().Set("Retry-After", "1")
			http.Error(w, "rate limit exceeded", http.StatusTooManyRequests)
			return
		}
		next.ServeHTTP(w, r)
	})
}

func boundedStreams(next http.Handler) http.Handler {
	slots := make(chan struct{}, 8)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		select {
		case slots <- struct{}{}:
			defer func() { <-slots }()
		default:
			w.Header().Set("Retry-After", "1")
			http.Error(w, "subscription capacity reached", http.StatusTooManyRequests)
			return
		}
		// Bound stream lifetime; clients can explicitly reconnect after loss.
		ctx, cancel := context.WithTimeout(r.Context(), 2*time.Minute)
		defer cancel()
		next.ServeHTTP(w, r.WithContext(ctx))
	})
}

func routeMCP(core http.Handler, quota limits) http.Handler {
	catalog := rateLimited("catalog", quota.catalog, core)
	reads := rateLimited("read", quota.reads, core)
	refresh := rateLimited("refresh", quota.refresh, core)
	streams := rateLimited("stream", quota.streams, boundedStreams(core))
	dispatch := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost {
			core.ServeHTTP(w, r)
			return
		}
		if r.Header.Get("Mcp-Protocol-Version") != protocol.Version {
			http.Error(w, "unsupported protocol version", http.StatusBadRequest)
			return
		}
		method, name := r.Header.Get("Mcp-Method"), r.Header.Get("Mcp-Name")
		switch {
		case method == "subscriptions/listen":
			streams.ServeHTTP(w, r)
		case method == "tools/call" && name == refreshTool:
			refresh.ServeHTTP(w, r)
		case method == "server/discover" || method == "tools/list" ||
			method == "skills/list" || method == "skills/get" ||
			method == "resources/directory/read" ||
			(method == "resources/read" && strings.HasPrefix(name, "skill://")):
			catalog.ServeHTTP(w, r)
		default:
			reads.ServeHTTP(w, r)
		}
	})
	// Validate the JSON-RPC body against its routing mirrors *before*
	// choosing a lane or consuming its budget. These are not auth headers.
	return discovery.Routing(dispatch, maxBody)
}

func serveDocument(mux *http.ServeMux, path, mediaType string, document any) error {
	body, err := json.Marshal(document)
	if err != nil {
		return err
	}
	mux.HandleFunc("GET "+path, func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", mediaType)
		_, _ = w.Write(body)
	})
	return nil
}

func newGateway(quota limits) (http.Handler, error) {
	raw, err := assets.ReadFile("server.json")
	if err != nil {
		return nil, err
	}
	var registry discovery.RegistryServer
	if err := json.Unmarshal(raw, &registry); err != nil {
		return nil, err
	}
	if err := registry.Validate(); err != nil {
		return nil, err
	}
	server, err := newInventoryServer(registry)
	if err != nil {
		return nil, err
	}
	core := mcp.NewStreamableHTTPHandler(func(*http.Request) *mcp.Server { return server }, &mcp.StreamableHTTPOptions{
		Stateless: true, JSONResponse: true,
		MaxRequestBodyBytes: maxBody, PropagateRequestCancellation: true,
	})
	mux := http.NewServeMux()
	mux.Handle("/mcp", routeMCP(core, quota))
	remotes := make([]discovery.Remote, len(registry.Remotes))
	for i, remote := range registry.Remotes {
		remote.SupportedVersions = []string{protocol.Version}
		remote.Extensions = map[string]any{skills.Extension: map[string]any{"directoryRead": true}}
		remotes[i] = remote
	}
	card := discovery.ServerCard{
		Schema: discovery.CardSchema, Name: registry.Name, Description: registry.Description,
		Version: registry.Version, Remotes: remotes,
	}
	if err := card.Validate(); err != nil {
		return nil, err
	}
	if err := serveDocument(mux, "/mcp/server-card", "application/mcp-server-card+json", card); err != nil {
		return nil, err
	}
	if err := serveDocument(mux, "/server.json", "application/json", registry); err != nil {
		return nil, err
	}
	return http.NewCrossOriginProtection().Handler(mux), nil
}

func run(ctx context.Context, port uint) error {
	if port > 65535 {
		return errors.New("invalid port")
	}
	handler, err := newGateway(defaultLimits())
	if err != nil {
		return err
	}
	listener, err := (&net.ListenConfig{}).Listen(ctx, "tcp", fmt.Sprintf("127.0.0.1:%d", port))
	if err != nil {
		return err
	}
	defer func() { _ = listener.Close() }()
	server := &http.Server{
		Handler: handler, ReadHeaderTimeout: 5 * time.Second, ReadTimeout: 15 * time.Second,
		IdleTimeout: 30 * time.Second, MaxHeaderBytes: 16 << 10,
		BaseContext: func(net.Listener) context.Context { return ctx },
	}
	fmt.Printf("http://%s/mcp\n", listener.Addr())
	served := make(chan error, 1)
	go func() { served <- server.Serve(listener) }()
	select {
	case err := <-served:
		return err
	case <-ctx.Done():
		shutdown, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		err := server.Shutdown(shutdown)
		if err != nil {
			_ = server.Close()
		}
		if serveErr := <-served; !errors.Is(serveErr, http.ErrServerClosed) {
			return serveErr
		}
		return err
	}
}

func main() {
	port := flag.Uint("port", 8080, "loopback listen port (0 for an ephemeral port)")
	flag.Parse()
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	err := run(ctx, *port)
	stop()
	if err != nil {
		log.Print("Gateway could not start or serve")
		os.Exit(1)
	}
}

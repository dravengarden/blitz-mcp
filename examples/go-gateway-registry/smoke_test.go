package main

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/dravengarden/blitz-mcp/sdk/go/client"
	"github.com/dravengarden/blitz-mcp/sdk/go/discovery"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/dravengarden/blitz-mcp/sdk/go/resources"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"golang.org/x/time/rate"
)

func document[T any](t *testing.T, ctx context.Context, httpClient *http.Client, url, mediaType string) T {
	t.Helper()
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		t.Fatal(err)
	}
	resp, err := httpClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = resp.Body.Close() }()
	if resp.StatusCode != http.StatusOK || resp.Header.Get("Content-Type") != mediaType {
		t.Fatal("unexpected discovery response", resp.StatusCode)
	}
	var data T
	if err := json.NewDecoder(resp.Body).Decode(&data); err != nil {
		t.Fatal(err)
	}
	return data
}

func verifiedSkill(t *testing.T, ctx context.Context, cs *mcp.ClientSession) {
	t.Helper()
	list, err := client.ListSkills(ctx, cs)
	if err != nil {
		t.Fatal(err)
	}
	if len(list.Skills) != 1 || list.CacheScope != "public" || list.TTLMs != 60000 {
		t.Fatal("unexpected skills listing")
	}
	entry, err := client.GetSkill(ctx, cs, list.Skills[0].URI)
	if err != nil {
		t.Fatal(err)
	}
	bytes, err := client.ReadVerified(ctx, cs, entry, "skill://gateway/stock-watch/SKILL.md")
	if err != nil || !strings.Contains(string(bytes), "Watch inventory") {
		t.Fatal("embedded manifest verification failed", err)
	}
	dir, err := client.ReadDirectory(ctx, cs, "skill://gateway/stock-watch")
	if err != nil || len(dir.Resources) != 2 {
		t.Fatal("unexpected embedded directory", err)
	}
	guide, err := client.ReadVerified(ctx, cs, entry, "skill://gateway/stock-watch/references/inventory.md")
	if err != nil || !strings.Contains(string(guide), "revision") {
		t.Fatal("verified reference unavailable", err)
	}
}

func readStock(t *testing.T, ctx context.Context, cs *mcp.ClientSession) stockView {
	t.Helper()
	r, err := cs.ReadResource(ctx, &mcp.ReadResourceParams{URI: stockURI})
	if err != nil {
		t.Fatal(err)
	}
	if len(r.Contents) != 1 || r.Contents[0].URI != stockURI || r.TTLMs != 0 || r.CacheScope != "private" {
		t.Fatal("unexpected inventory resource")
	}
	var value stockView
	if err := json.Unmarshal([]byte(r.Contents[0].Text), &value); err != nil {
		t.Fatal(err)
	}
	return value
}

func rawRefresh(t *testing.T, ctx context.Context, httpClient *http.Client, endpoint, mirror string, expected int) {
	t.Helper()
	body := `{"jsonrpc":"2.0","id":99,"method":"tools/call","params":{"name":"refresh_stock","arguments":{},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"gateway-smoke","version":"0.1.0"},"io.modelcontextprotocol/clientCapabilities":{}}}}`
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint, strings.NewReader(body))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept", "application/json, text/event-stream")
	req.Header.Set("Mcp-Protocol-Version", protocol.Version)
	req.Header.Set("Mcp-Method", "tools/call")
	req.Header.Set("Mcp-Name", mirror)
	resp, err := httpClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = resp.Body.Close() }()
	if resp.StatusCode != expected {
		t.Fatalf("gateway HTTP status %d, want %d", resp.StatusCode, expected)
	}
	if expected == http.StatusTooManyRequests && (resp.Header.Get("Retry-After") != "1" || resp.Header.Get("X-Example-Lane") != "refresh") {
		t.Fatal("wrong rate-limit response")
	}
}

type subscriptionEvent struct {
	id  string
	uri string
}

func receive[T any](t *testing.T, ctx context.Context, ch <-chan T) T {
	t.Helper()
	select {
	case event := <-ch:
		return event
	case <-ctx.Done():
		t.Fatal("subscription timeout")
		var zero T
		return zero
	}
}

func TestGatewayHTTP(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	quota := defaultLimits()
	// A fixed one-token write budget makes the 429 assertion deterministic,
	// without timing-dependent sleeps. Other lanes have their normal quota.
	quota.refresh = rate.NewLimiter(0, 1)
	handler, err := newGateway(quota)
	if err != nil {
		t.Fatal(err)
	}
	host := httptest.NewServer(handler)
	defer host.Close()
	httpClient := host.Client()
	registry := document[discovery.RegistryServer](t, ctx, httpClient, host.URL+"/server.json", "application/json")
	card := document[discovery.ServerCard](t, ctx, httpClient, host.URL+"/mcp/server-card", "application/mcp-server-card+json")
	if err := registry.Validate(); err != nil {
		t.Fatal(err)
	}
	if err := card.Validate(); err != nil {
		t.Fatal(err)
	}
	if card.Name != registry.Name || card.Remotes[0].URL != registry.Remotes[0].URL ||
		!slices.Equal(card.Remotes[0].SupportedVersions, []string{protocol.Version}) {
		t.Fatal("card and registry disagree")
	}

	acks := make(chan subscriptionEvent, 4)
	updates := make(chan subscriptionEvent, 4)
	c, err := client.NewWithOptions("gateway-smoke", "0.1.0", client.Options{
		Skills: true, Directory: true,
		MCP: mcp.ClientOptions{
			ResourceUpdatedHandler: func(_ context.Context, req *mcp.ResourceUpdatedNotificationRequest) {
				if id := resources.SubscriptionMeta(req.Params); id != nil {
					select {
					case updates <- subscriptionEvent{fmt.Sprint(id), req.Params.URI}:
					default:
					}
				}
			},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	// Observe the SDK's real acknowledgment, rather than sleeping to guess
	// whether its background subscriptions/listen POST has connected.
	c.AddReceivingMiddleware(func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, req mcp.Request) (mcp.Result, error) {
			if method == "notifications/subscriptions/acknowledged" {
				if ack, ok := req.(*mcp.ClientRequest[*mcp.SubscriptionsAcknowledgedParams]); ok && ack.Params != nil {
					if slices.Equal(ack.Params.Notifications.ResourceSubscriptions, []string{stockURI}) {
						if id := resources.SubscriptionMeta(ack.Params); id != nil {
							select {
							case acks <- subscriptionEvent{fmt.Sprint(id), stockURI}:
							default:
							}
						}
					}
				}
			}
			return next(ctx, method, req)
		}
	})
	endpoint := host.URL + "/mcp"
	cs, err := client.Connect(ctx, c, client.HTTPTransport(endpoint, httpClient))
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = cs.Close() }()
	discovered, err := cs.Discover(ctx, &mcp.DiscoverParams{})
	if err != nil || !slices.Equal(discovered.SupportedVersions, []string{protocol.Version}) {
		t.Fatal("unexpected runtime discovery", err)
	}
	list, err := cs.ListTools(ctx, &mcp.ListToolsParams{})
	if err != nil || len(list.Tools) != 1 || list.Tools[0].Name != refreshTool {
		t.Fatal("unexpected tools", err)
	}
	verifiedSkill(t, ctx, cs)
	before := readStock(t, ctx, cs)

	// A mismatched mirror is rejected before any refresh or quota consumption.
	rawRefresh(t, ctx, httpClient, endpoint, "other_tool", http.StatusBadRequest)
	if readStock(t, ctx, cs) != before {
		t.Fatal("mismatched route modified the resource")
	}
	// On the pinned modern protocol Subscribe opens subscriptions/listen.
	if err := cs.Subscribe(ctx, &mcp.SubscribeParams{URI: stockURI}); err != nil {
		t.Fatal(err)
	}
	ack := receive(t, ctx, acks)
	result, err := cs.CallTool(ctx, &mcp.CallToolParams{Name: refreshTool, Arguments: emptyInput{}})
	if err != nil || result.IsError {
		t.Fatal("refresh failed", err)
	}
	event := receive(t, ctx, updates)
	if event != ack {
		t.Fatal("resource update does not match acknowledged subscription")
	}
	after := readStock(t, ctx, cs)
	if after.Revision != before.Revision+1 || after.Units != before.Units+1 {
		t.Fatal("notification did not correspond to the updated inventory")
	}
	// The refresh lane is exhausted, but read and catalog lanes still work.
	rawRefresh(t, ctx, httpClient, endpoint, refreshTool, http.StatusTooManyRequests)
	if readStock(t, ctx, cs) != after {
		t.Fatal("rate-limited refresh changed the resource")
	}
	verifiedSkill(t, ctx, cs)
	if err := cs.Unsubscribe(ctx, &mcp.UnsubscribeParams{URI: stockURI}); err != nil {
		t.Fatal(err)
	}
}

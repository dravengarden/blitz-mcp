// Package client implements a dual-era (2026-07-28 + 2025-11-25) HTTP JSON-RPC
// client for Blitz MCP servers.
package client

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"strings"
	"sync/atomic"
)

const (
	MCPLatest = "2026-07-28"
	MCPLegacy = "2025-11-25"
)

type Option func(*Client)

func WithHeader(k, v string) Option     { return func(c *Client) { c.headers[k] = v } }
func WithProtocolVersion(v string) Option { return func(c *Client) { c.protocolVersion = v } }
func WithToolPrefix(p string) Option    { return func(c *Client) { c.toolPrefix = p } }
func WithHTTPClient(hc *http.Client) Option { return func(c *Client) { c.httpClient = hc } }

type ToolCallReply struct {
	IsError           bool
	StructuredContent map[string]any
	Raw               map[string]any
}

type Client struct {
	endpoint        string
	headers         map[string]string
	protocolVersion string
	toolPrefix      string
	httpClient      *http.Client
	nextID          atomic.Int64
}

func New(endpoint string, opts ...Option) *Client {
	c := &Client{
		endpoint:        endpoint,
		headers:         map[string]string{},
		protocolVersion: MCPLatest,
		httpClient:      http.DefaultClient,
	}
	for _, opt := range opts {
		opt(c)
	}
	return c
}

func (c *Client) RPC(ctx context.Context, method string, params map[string]any) (map[string]any, error) {
	id := c.nextID.Add(1)
	p := map[string]any{}
	for k, v := range params {
		p[k] = v
	}
	if c.protocolVersion == MCPLatest {
		p["_meta"] = map[string]any{
			"io.modelcontextprotocol/protocolVersion":    MCPLatest,
			"io.modelcontextprotocol/clientCapabilities": map[string]any{},
		}
	}
	payload, err := json.Marshal(map[string]any{
		"jsonrpc": "2.0",
		"id":      id,
		"method":  method,
		"params":  p,
	})
	if err != nil {
		return nil, err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, c.endpoint, bytes.NewReader(payload))
	if err != nil {
		return nil, err
	}
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept", "application/json, text/event-stream")
	req.Header.Set("MCP-Protocol-Version", c.protocolVersion)
	for k, v := range c.headers {
		req.Header.Set(k, v)
	}
	if c.protocolVersion == MCPLatest {
		req.Header.Set("Mcp-Method", method)
		if method == "tools/call" {
			if name, ok := p["name"].(string); ok {
				req.Header.Set("Mcp-Name", name)
			}
		} else if method == "resources/read" {
			if uri, ok := p["uri"].(string); ok {
				req.Header.Set("Mcp-Name", uri)
			}
		}
	}
	resp, err := c.httpClient.Do(req)
	if err != nil {
		return nil, err
	}
	defer resp.Body.Close()
	raw, err := io.ReadAll(resp.Body)
	if err != nil {
		return nil, err
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, fmt.Errorf("blitz mcp HTTP %d on %s: %s", resp.StatusCode, method, string(raw))
	}
	jsonBytes := raw
	if strings.Contains(resp.Header.Get("Content-Type"), "text/event-stream") {
		for _, line := range strings.Split(string(raw), "\n") {
			if strings.HasPrefix(line, "data:") {
				jsonBytes = []byte(strings.TrimSpace(strings.TrimPrefix(line, "data:")))
			}
		}
	}
	var env struct {
		Result map[string]any `json:"result"`
		Error  any            `json:"error"`
	}
	if err := json.Unmarshal(jsonBytes, &env); err != nil {
		return nil, err
	}
	if env.Error != nil {
		return nil, fmt.Errorf("json-rpc error: %v", env.Error)
	}
	return env.Result, nil
}

func (c *Client) CallTool(ctx context.Context, name string, args map[string]any) (*ToolCallReply, error) {
	if args == nil {
		args = map[string]any{}
	}
	res, err := c.RPC(ctx, "tools/call", map[string]any{
		"name":      c.toolPrefix + name,
		"arguments": args,
	})
	if err != nil {
		return nil, err
	}
	isErr, _ := res["isError"].(bool)
	sc, _ := res["structuredContent"].(map[string]any)
	return &ToolCallReply{IsError: isErr, StructuredContent: sc, Raw: res}, nil
}

func (c *Client) Status(ctx context.Context) (*ToolCallReply, error) {
	return c.CallTool(ctx, "status", nil)
}

func (c *Client) Help(ctx context.Context, topic string) (*ToolCallReply, error) {
	if topic == "" {
		topic = "index"
	}
	return c.CallTool(ctx, "read", map[string]any{"help": topic})
}

func (c *Client) Read(ctx context.Context, program, language string) (*ToolCallReply, error) {
	if language == "" {
		language = "ts"
	}
	return c.CallTool(ctx, "read", map[string]any{"program": program, "language": language})
}

func (c *Client) Receipt(ctx context.Context, operation, domain string) (*ToolCallReply, error) {
	args := map[string]any{"operation": operation}
	if domain != "" {
		args["domain"] = domain
	}
	return c.CallTool(ctx, "receipt", args)
}

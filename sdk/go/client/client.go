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
	// Value holds the decoded JSON result regardless of shape (object, array,
	// string, number, bool). When structuredContent is omitted under MCP
	// 2025-11-25 (e.g. for non-object direct-read results), Value decodes the
	// JSON text block from content[0].text.
	Value any
	Raw   map[string]any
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

func (c *Client) CallExactTool(ctx context.Context, name string, args map[string]any) (*ToolCallReply, error) {
	if args == nil {
		args = map[string]any{}
	}
	res, err := c.RPC(ctx, "tools/call", map[string]any{
		"name":      name,
		"arguments": args,
	})
	if err != nil {
		return nil, err
	}
	isErr, _ := res["isError"].(bool)
	var val any
	if scRaw, ok := res["structuredContent"]; ok && scRaw != nil {
		val = scRaw
	} else if content, ok := res["content"].([]any); ok && len(content) > 0 {
		if first, ok := content[0].(map[string]any); ok {
			if text, ok := first["text"].(string); ok {
				var decoded any
				if err := json.Unmarshal([]byte(text), &decoded); err == nil {
					val = decoded
				} else {
					val = text
				}
			}
		}
	}
	sc, _ := val.(map[string]any)
	return &ToolCallReply{IsError: isErr, StructuredContent: sc, Value: val, Raw: res}, nil
}

func (c *Client) CallTool(ctx context.Context, name string, args map[string]any) (*ToolCallReply, error) {
	return c.CallExactTool(ctx, c.toolPrefix+name, args)
}

func (c *Client) ListTools(ctx context.Context) (map[string]any, error) {
	return c.RPC(ctx, "tools/list", nil)
}

func (c *Client) ListResources(ctx context.Context) (map[string]any, error) {
	return c.RPC(ctx, "resources/list", nil)
}

func (c *Client) ReadResource(ctx context.Context, uri string) (map[string]any, error) {
	return c.RPC(ctx, "resources/read", map[string]any{"uri": uri})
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

func (c *Client) ExecuteAction(ctx context.Context, action string, arguments map[string]any, operation string) (*ToolCallReply, error) {
	if arguments == nil {
		arguments = map[string]any{}
	}
	args := map[string]any{
		"action":    action,
		"arguments": arguments,
	}
	if operation != "" {
		args["operation"] = operation
	}
	return c.CallTool(ctx, "execute", args)
}

func (c *Client) ExecuteProgram(ctx context.Context, program, operation, language string, timeoutMs int) (*ToolCallReply, error) {
	if language == "" {
		language = "ts"
	}
	args := map[string]any{
		"program":   program,
		"operation": operation,
		"language":  language,
	}
	if timeoutMs > 0 {
		args["timeout_ms"] = timeoutMs
	}
	return c.CallTool(ctx, "execute", args)
}

func (c *Client) Receipt(ctx context.Context, operation, domain string) (*ToolCallReply, error) {
	args := map[string]any{"operation": operation}
	if domain != "" {
		args["domain"] = domain
	}
	return c.CallTool(ctx, "receipt", args)
}

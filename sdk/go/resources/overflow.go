package resources

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"fmt"

	"github.com/modelcontextprotocol/go-sdk/mcp"
	"sync"
	"time"
)

type Payload struct {
	Data      []byte
	Principal string
	Expires   time.Time
}
type OverflowStore interface {
	Put(context.Context, string, Payload) error
	Get(context.Context, string, string) (Payload, error)
}
type MemoryStore struct {
	mu    sync.Mutex
	items map[string]Payload
}

func (m *MemoryStore) Put(ctx context.Context, uri string, p Payload) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return err
	}
	if m.items == nil {
		m.items = make(map[string]Payload)
	}
	for k, v := range m.items {
		if !time.Now().Before(v.Expires) {
			delete(m.items, k)
		}
	}
	p.Data = append([]byte(nil), p.Data...)
	m.items[uri] = p
	return nil
}
func (m *MemoryStore) Get(ctx context.Context, uri, principal string) (Payload, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return Payload{}, err
	}
	p, ok := m.items[uri]
	if !ok || p.Principal != principal || !time.Now().Before(p.Expires) {
		return Payload{}, fmt.Errorf("resource not found")
	}
	p.Data = append([]byte(nil), p.Data...)
	return p, nil
}

// RegisterOverflow installs an authorization-scoped, expiring resource store.
func RegisterOverflow(s *mcp.Server, store OverflowStore, threshold int, ttl time.Duration, principal func(context.Context) (string, error)) error {
	if threshold < 0 || ttl <= 0 || principal == nil || store == nil {
		return fmt.Errorf("invalid overflow configuration")
	}
	s.AddResourceTemplate(&mcp.ResourceTemplate{Name: "Full result", URITemplate: "overflow://results/{id}", MIMEType: "application/json"}, func(ctx context.Context, r *mcp.ReadResourceRequest) (*mcp.ReadResourceResult, error) {
		caller, err := principal(ctx)
		if err != nil || caller == "" {
			return nil, fmt.Errorf("missing principal")
		}
		p, err := store.Get(ctx, r.Params.URI, caller)
		if err != nil {
			return nil, err
		}
		return &mcp.ReadResourceResult{Cacheable: mcp.Cacheable{CacheScope: "private", TTLMs: max(0, int(time.Until(p.Expires).Milliseconds()))}, Contents: []*mcp.ResourceContents{{URI: r.Params.URI, MIMEType: "application/json", Text: string(p.Data)}}}, nil
	})
	s.AddReceivingMiddleware(func(next mcp.MethodHandler) mcp.MethodHandler {
		return func(ctx context.Context, method string, r mcp.Request) (mcp.Result, error) {
			result, err := next(ctx, method, r)
			if err != nil || method != "tools/call" {
				return result, err
			}
			tool, ok := result.(*mcp.CallToolResult)
			if !ok || tool == nil || tool.InputRequests != nil || tool.RequestState != "" {
				return result, nil
			}
			raw, err := json.Marshal(tool)
			if err != nil {
				return nil, err
			}
			var fields map[string]json.RawMessage
			if err = json.Unmarshal(raw, &fields); err != nil {
				return nil, err
			}
			fields["resultType"] = json.RawMessage(`"complete"`)
			b, overflow, err := EncodeResult(fields, threshold)
			if err != nil {
				return nil, err
			}
			if !overflow {
				return result, nil
			}
			caller, err := principal(ctx)
			if err != nil || caller == "" {
				return nil, fmt.Errorf("missing principal")
			}
			var id [16]byte
			if _, err = rand.Read(id[:]); err != nil {
				return nil, err
			}
			uri := "overflow://results/" + hex.EncodeToString(id[:])
			if err = store.Put(ctx, uri, Payload{Data: b, Principal: caller, Expires: time.Now().Add(ttl)}); err != nil {
				return nil, err
			}
			return OverflowLink(uri, int64(len(b)), tool.IsError), nil
		}
	})
	return nil
}

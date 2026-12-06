package resources

import (
	"context"
	"encoding/json"
	"sync"
	"time"
)

type cacheKey struct{ scope, principal, key string }
type cacheEntry struct {
	data             []byte
	received         time.Time
	ttl              time.Duration
	scope, principal string
}
type Cache[T any] struct {
	mu    sync.Mutex
	items map[cacheKey]cacheEntry
}

func (c *Cache[T]) Put(ctx context.Context, key, principal, scope string, ttl time.Duration, now time.Time, v T) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if ttl <= 0 || scope != "public" && scope != "private" || scope == "private" && principal == "" {
		return nil
	}
	b, err := json.Marshal(v)
	if err != nil {
		return err
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.items == nil {
		c.items = map[cacheKey]cacheEntry{}
	}
	for k, e := range c.items {
		if !Fresh(e.received, now, e.ttl, e.scope, e.principal, e.principal) {
			delete(c.items, k)
		}
	}
	if scope == "public" {
		principal = ""
	}
	c.items[cacheKey{scope, principal, key}] = cacheEntry{b, now, ttl, scope, principal}
	return nil
}
func (c *Cache[T]) Get(ctx context.Context, key, principal string, now time.Time) (T, bool) {
	var v T
	if ctx.Err() != nil {
		return v, false
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	for _, k := range []cacheKey{{"private", principal, key}, {"public", "", key}} {
		if e, ok := c.items[k]; ok && Fresh(e.received, now, e.ttl, e.scope, principal, e.principal) {
			if json.Unmarshal(e.data, &v) == nil {
				return v, true
			}
		}
	}
	return v, false
}
func (c *Cache[T]) Clear() { c.mu.Lock(); defer c.mu.Unlock(); c.items = nil }

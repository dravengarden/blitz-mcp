package client

import (
	"context"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/skills"
	"sync"
)

type approvalKey struct{ origin, uri string }

// Approvals stores content-bound decisions separately for each server origin.
// A changed manifest invalidates the old decision.
type Approvals struct {
	mu      sync.Mutex
	digests map[approvalKey]string
}

func (a *Approvals) Approve(ctx context.Context, origin string, entry skills.Skill) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if origin == "" {
		return fmt.Errorf("missing origin")
	}
	digest, err := skills.ApprovalDigest(entry, origin)
	if err != nil {
		return err
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.digests == nil {
		a.digests = map[approvalKey]string{}
	}
	a.digests[approvalKey{origin, entry.URI}] = digest
	return nil
}
func (a *Approvals) Valid(ctx context.Context, origin string, entry skills.Skill) bool {
	if ctx.Err() != nil {
		return false
	}
	digest, err := skills.ApprovalDigest(entry, origin)
	a.mu.Lock()
	defer a.mu.Unlock()
	key := approvalKey{origin, entry.URI}
	if err != nil || a.digests[key] != digest {
		delete(a.digests, key)
		return false
	}
	return true
}
func (a *Approvals) Invalidate(origin, uri string) {
	a.mu.Lock()
	defer a.mu.Unlock()
	delete(a.digests, approvalKey{origin, uri})
}

// Package resources contains bounded resource retrieval and caching policies.
package resources

import (
	"context"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"io"
	"io/fs"
	"math"
	"net/url"
	"path"
	"strings"
	"time"
)

type ResourceTemplate[Params any] struct {
	Template *mcp.ResourceTemplate
	Decode   func(string) (Params, error)
	Read     func(context.Context, Params) (*mcp.ReadResourceResult, error)
}

func (t ResourceTemplate[P]) Register(s *mcp.Server) {
	s.AddResourceTemplate(t.Template, func(ctx context.Context, r *mcp.ReadResourceRequest) (*mcp.ReadResourceResult, error) {
		p, err := t.Decode(r.Params.URI)
		if err != nil {
			return nil, err
		}
		return t.Read(ctx, p)
	})
}
func ReadFS(ctx context.Context, source fs.FS, path string, max int64) ([]byte, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if !fs.ValidPath(path) || strings.Contains(path, "\\") || max < 0 || max == math.MaxInt64 {
		return nil, fmt.Errorf("invalid path or limit")
	}
	if err := rejectSymlink(source, path); err != nil {
		return nil, err
	}
	f, err := source.Open(path)
	if err != nil {
		return nil, err
	}
	defer func() { _ = f.Close() }()
	b, err := io.ReadAll(io.LimitReader(f, max+1))
	if err != nil {
		return nil, err
	}
	if int64(len(b)) > max {
		return nil, fmt.Errorf("resource exceeds limit")
	}
	return b, ctx.Err()
}
func Guard(uri, scheme string) error {
	u, err := url.Parse(uri)
	if err != nil || u.Scheme != scheme || u.User != nil || u.Host == "" || u.Fragment != "" || strings.ContainsRune(u.Path, 0) {
		return fmt.Errorf("invalid URI")
	}
	for _, part := range strings.Split(u.Path, "/") {
		if part == ".." || part == "." || strings.Contains(part, "\\") {
			return fmt.Errorf("invalid path")
		}
	}
	return nil
}
func Fresh(received, now time.Time, ttl time.Duration, scope, principal, cachedFor string) bool {
	return ttl > 0 && !now.Before(received) && now.Sub(received) < ttl && (scope == "public" || scope == "private" && principal == cachedFor)
}

func rejectSymlink(source fs.FS, name string) error {
	if name == "." {
		return nil
	}
	parent := path.Dir(name)
	if parent != "." {
		if err := rejectSymlink(source, parent); err != nil {
			return err
		}
	}
	entries, err := fs.ReadDir(source, parent)
	if err != nil {
		return err
	}
	for _, entry := range entries {
		if entry.Name() == path.Base(name) {
			if entry.Type()&fs.ModeSymlink != 0 {
				return fmt.Errorf("symlink forbidden")
			}
			return nil
		}
	}
	return fs.ErrNotExist
}

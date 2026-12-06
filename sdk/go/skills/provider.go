package skills

import (
	"context"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/resources"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"io/fs"
	"net/url"
	"sort"
	"strings"
)

// FSProvider works with embed.FS, os.DirFS, and virtual filesystems.
type FSProvider struct {
	FS   fs.FS
	Base string
}

func (p FSProvider) List(ctx context.Context) ([]Skill, error) {
	out := []Skill{}
	err := fs.WalkDir(p.FS, ".", func(path string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.Type()&fs.ModeSymlink != 0 {
			return fmt.Errorf("symlink forbidden")
		}
		if d.Name() != "SKILL.md" {
			return nil
		}
		dir := strings.TrimSuffix(path, "SKILL.md")
		dir = strings.TrimSuffix(dir, "/")
		sub := p.FS
		base := strings.TrimSuffix(p.Base, "/")
		if dir != "" {
			sub, err = fs.Sub(p.FS, dir)
			if err != nil {
				return err
			}
			base += "/" + (&url.URL{Path: dir}).EscapedPath()
		}
		entry, err := Manifest(ctx, sub, base)
		if err != nil {
			return err
		}
		out = append(out, entry)
		return nil
	})
	return out, err
}
func (p FSProvider) Read(ctx context.Context, uri string) ([]byte, error) {
	if err := resources.Guard(uri, "skill"); err != nil {
		return nil, err
	}
	path, ok := strings.CutPrefix(uri, strings.TrimSuffix(p.Base, "/")+"/")
	if !ok {
		return nil, fmt.Errorf("not found")
	}
	path, err := url.PathUnescape(path)
	if err != nil {
		return nil, err
	}
	// Walk the source before opening to reject symlinks.
	entries, err := p.List(ctx)
	if err != nil {
		return nil, err
	}
	for _, e := range entries {
		for _, file := range e.Resources {
			if file.URI == uri {
				return resources.ReadFS(ctx, p.FS, path, 16<<20)
			}
		}
	}
	return nil, fmt.Errorf("not found")
}

type DynamicProvider struct {
	Entry    Skill
	Generate func(context.Context, string) ([]byte, error)
}

func (p DynamicProvider) List(ctx context.Context) ([]Skill, error) {
	s := p.Entry
	s.Dynamic = true
	return []Skill{s}, ctx.Err()
}
func (p DynamicProvider) Read(ctx context.Context, uri string) ([]byte, error) {
	if uri != p.Entry.URI || p.Generate == nil {
		return nil, fmt.Errorf("not found")
	}
	b, err := p.Generate(ctx, uri)
	if err != nil {
		return nil, err
	}
	if len(b) > 16<<20 {
		return nil, fmt.Errorf("skill exceeds byte budget")
	}
	return b, ctx.Err()
}

type Source struct {
	Provider Provider
	Allow    func(context.Context) bool
}
type Catalog []Source

func (c Catalog) List(ctx context.Context) ([]Skill, error) {
	out := []Skill{}
	seen := map[string]bool{}
	for _, src := range c {
		if src.Allow != nil && !src.Allow(ctx) {
			continue
		}
		entries, err := src.Provider.List(ctx)
		if err != nil {
			return nil, err
		}
		for _, e := range entries {
			if seen[e.URI] {
				return nil, fmt.Errorf("duplicate skill")
			}
			seen[e.URI] = true
			out = append(out, e)
		}
	}
	sort.Slice(out, func(i, j int) bool { return out[i].URI < out[j].URI })
	return out, nil
}
func (c Catalog) Read(ctx context.Context, uri string) ([]byte, error) {
	for _, src := range c {
		if src.Allow != nil && !src.Allow(ctx) {
			continue
		}
		entries, err := src.Provider.List(ctx)
		if err != nil {
			return nil, err
		}
		for _, e := range entries {
			if e.Dynamic && e.URI == uri {
				return src.Provider.Read(ctx, uri)
			}
			for _, f := range e.Resources {
				if f.URI == uri {
					return src.Provider.Read(ctx, uri)
				}
			}
		}
	}
	return nil, fmt.Errorf("not found")
}

// RegisterResource exposes listed skill files through the standard resource API.
func RegisterResource(s *mcp.Server, p Provider) {
	s.AddResourceTemplate(&mcp.ResourceTemplate{Name: "Skill file", URITemplate: "skill://{+path}"}, func(ctx context.Context, r *mcp.ReadResourceRequest) (*mcp.ReadResourceResult, error) {
		b, err := p.Read(ctx, r.Params.URI)
		if err != nil {
			return nil, err
		}
		return &mcp.ReadResourceResult{Cacheable: mcp.Cacheable{CacheScope: "private"}, Contents: []*mcp.ResourceContents{{URI: r.Params.URI, Blob: b}}}, nil
	})
}

// CacheScope reflects whether the catalog has caller-dependent entries.
func (c Catalog) CacheScope() string {
	for _, source := range c {
		if source.Allow != nil {
			return "private"
		}
	}
	return "public"
}

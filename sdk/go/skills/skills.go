// Package skills loads and verifies skill manifests from Go filesystems.
package skills

import (
	"bytes"
	"context"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/dravengarden/blitz-mcp/sdk/go/resources"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"gopkg.in/yaml.v3"
	"io/fs"
	"sort"
	"strings"
)

const Extension = "io.modelcontextprotocol/skills"

type File struct {
	URI    string `json:"uri"`
	Size   int    `json:"size"`
	Digest string `json:"digest"`
}
type Skill struct {
	URI         string         `json:"uri"`
	Frontmatter map[string]any `json:"frontmatter"`
	Resources   []File         `json:"resources"`
}
type Provider interface {
	List(context.Context) ([]Skill, error)
	Read(context.Context, string) ([]byte, error)
}

func Frontmatter(b []byte) (map[string]any, error) {
	lines := bytes.Split(b, []byte("\n"))
	if len(lines) < 3 || string(bytes.TrimSpace(lines[0])) != "---" {
		return nil, fmt.Errorf("missing frontmatter")
	}
	for i := 1; i < len(lines); i++ {
		if string(bytes.TrimSpace(lines[i])) == "---" {
			var result map[string]any
			if err := yaml.Unmarshal(bytes.Join(lines[1:i], []byte("\n")), &result); err != nil {
				return nil, err
			}
			for _, key := range []string{"name", "description"} {
				v, ok := result[key].(string)
				if !ok || strings.TrimSpace(v) == "" {
					return nil, fmt.Errorf("invalid %s", key)
				}
			}
			return result, nil
		}
	}
	return nil, fmt.Errorf("unterminated frontmatter")
}
func Manifest(ctx context.Context, source fs.FS, base string) (Skill, error) {
	entry := Skill{URI: base, Resources: []File{}}
	b, err := resources.ReadFS(ctx, source, "SKILL.md", 16<<20)
	if err != nil {
		return entry, err
	}
	entry.Frontmatter, err = Frontmatter(b)
	if err != nil {
		return entry, err
	}
	remaining := int64(16 << 20)
	err = fs.WalkDir(source, ".", func(path string, d fs.DirEntry, e error) error {
		if e != nil {
			return e
		}
		if d.IsDir() {
			return nil
		}
		if !d.Type().IsRegular() || len(entry.Resources) >= 512 {
			return fmt.Errorf("invalid manifest entry")
		}
		b, e := resources.ReadFS(ctx, source, path, remaining)
		if e != nil {
			return e
		}
		remaining -= int64(len(b))
		entry.Resources = append(entry.Resources, File{URI: strings.TrimSuffix(base, "/") + "/" + path, Size: len(b), Digest: protocol.Digest(b)})
		return nil
	})
	sort.Slice(entry.Resources, func(i, j int) bool { return entry.Resources[i].URI < entry.Resources[j].URI })
	return entry, err
}
func Verify(entry Skill, uri string, b []byte) error {
	for _, f := range entry.Resources {
		if f.URI == uri && f.Size == len(b) && f.Digest == protocol.Digest(b) {
			return nil
		}
	}
	return fmt.Errorf("skill integrity mismatch")
}

type Params struct {
	mcp.ParamsBase
	URI string `json:"uri,omitempty"`
}
type ListResult struct {
	mcp.ResultBase
	ResultType string  `json:"resultType"`
	Skills     []Skill `json:"skills"`
	CacheScope string  `json:"cacheScope"`
}
type GetResult struct {
	mcp.ResultBase
	ResultType string `json:"resultType"`
	Skill      Skill  `json:"skill"`
	CacheScope string `json:"cacheScope"`
}

func Register(s *mcp.Server, p Provider) error {
	if err := mcp.AddReceivingCustomMethod(s, "skills/list", func(ctx context.Context, _ *mcp.ServerSession, _ *Params) (*ListResult, error) {
		entries, err := p.List(ctx)
		return &ListResult{ResultType: "complete", Skills: entries, CacheScope: "private"}, err
	}); err != nil {
		return err
	}
	return mcp.AddReceivingCustomMethod(s, "skills/get", func(ctx context.Context, _ *mcp.ServerSession, q *Params) (*GetResult, error) {
		entries, err := p.List(ctx)
		if err != nil {
			return nil, err
		}
		for _, entry := range entries {
			if entry.URI == q.URI {
				return &GetResult{ResultType: "complete", Skill: entry, CacheScope: "private"}, nil
			}
		}
		return nil, fmt.Errorf("skill not found")
	})
}

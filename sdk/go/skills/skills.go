// Package skills loads and verifies skill manifests from Go filesystems.
package skills

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/dravengarden/blitz-mcp/sdk/go/resources"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"gopkg.in/yaml.v3"
	"io/fs"
	"net/url"
	"path"
	"regexp"
	"sort"
	"strings"
	"unicode/utf8"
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
	Dynamic     bool           `json:"-"`
	Resources   []File         `json:"resources"`
}
type Provider interface {
	List(context.Context) ([]Skill, error)
	Read(context.Context, string) ([]byte, error)
}

func Frontmatter(b []byte) (map[string]any, error) {
	if !utf8.Valid(b) {
		return nil, fmt.Errorf("invalid UTF-8")
	}
	lines := bytes.Split(b, []byte("\n"))
	if len(lines) < 3 || string(bytes.TrimSuffix(lines[0], []byte("\r"))) != "---" {
		return nil, fmt.Errorf("missing frontmatter")
	}
	for i := 1; i < len(lines); i++ {
		if string(bytes.TrimSuffix(lines[i], []byte("\r"))) == "---" {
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
			if !validFrontmatter(result) {
				return nil, fmt.Errorf("invalid frontmatter")
			}
			return result, nil
		}
	}
	return nil, fmt.Errorf("unterminated frontmatter")
}
func Manifest(ctx context.Context, source fs.FS, base string) (Skill, error) {
	base = strings.TrimSuffix(base, "/")
	entry := Skill{URI: base + "/SKILL.md", Resources: []File{}}
	if err := skillGuard(base); err != nil {
		return entry, err
	}
	b, err := resources.ReadFS(ctx, source, "SKILL.md", 16<<20)
	if err != nil {
		return entry, err
	}
	entry.Frontmatter, err = Frontmatter(b)
	if err != nil {
		return entry, err
	}
	if entry.Frontmatter["name"] != path.Base(strings.TrimPrefix(base, "skill://")) {
		return entry, fmt.Errorf("name mismatch")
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
		entry.Resources = append(entry.Resources, File{URI: base + "/" + (&url.URL{Path: path}).EscapedPath(), Size: len(b), Digest: protocol.Digest(b)})
		return nil
	})
	sort.Slice(entry.Resources, func(i, j int) bool { return entry.Resources[i].URI < entry.Resources[j].URI })
	return entry, err
}
func Verify(entry Skill, uri string, b []byte) error {
	if err := Validate(entry); err != nil {
		return err
	}
	if entry.Dynamic {
		return fmt.Errorf("not_content_bound")
	}
	for _, f := range entry.Resources {
		if f.URI == uri {
			if f.Size != len(b) || f.Digest != protocol.Digest(b) {
				return fmt.Errorf("digest_mismatch")
			}
			if uri == entry.URI {
				fm, err := Frontmatter(b)
				if err != nil {
					return fmt.Errorf("invalid_contents")
				}
				a, e := protocol.CompactJSON(fm)
				b, f := protocol.CompactJSON(entry.Frontmatter)
				if e != nil || f != nil || !bytes.Equal(a, b) {
					return fmt.Errorf("frontmatter_mismatch")
				}
			}
			return nil
		}
	}
	return fmt.Errorf("unlisted_file")
}

var namePattern = regexp.MustCompile(`^[a-z0-9]+(-[a-z0-9]+)*$`)
var digestPattern = regexp.MustCompile(`^sha256:[a-f0-9]{64}$`)

func jsonValue(v any) bool {
	switch x := v.(type) {
	case string, bool, nil, int, int64, uint64, float64:
		return true
	case map[string]any:
		for _, v := range x {
			if !jsonValue(v) {
				return false
			}
		}
		return true
	case []any:
		for _, v := range x {
			if !jsonValue(v) {
				return false
			}
		}
		return true
	default:
		return false
	}
}
func (s Skill) MarshalJSON() ([]byte, error) {
	type alias Skill
	if s.Dynamic {
		return json.Marshal(struct {
			alias
			Resources string `json:"resources"`
		}{alias(s), "dynamic"})
	}
	return json.Marshal(alias(s))
}
func (s *Skill) UnmarshalJSON(b []byte) error {
	type alias Skill
	var v struct {
		alias
		Resources json.RawMessage `json:"resources"`
	}
	if err := json.Unmarshal(b, &v); err != nil {
		return err
	}
	*s = Skill(v.alias)
	if string(v.Resources) == `"dynamic"` {
		s.Dynamic = true
		return nil
	}
	return json.Unmarshal(v.Resources, &s.Resources)
}
func Validate(s Skill) error {
	root := strings.TrimSuffix(s.URI, "/SKILL.md")
	if root == s.URI || skillGuard(s.URI) != nil || path.Base(root) != s.Frontmatter["name"] || !validFrontmatter(s.Frontmatter) {
		return fmt.Errorf("invalid_manifest")
	}
	if s.Dynamic {
		return nil
	}
	seen := map[string]bool{}
	total := 0
	for _, f := range s.Resources {
		if seen[f.URI] || !strings.HasPrefix(f.URI, root+"/") || skillGuard(f.URI) != nil || f.Size < 0 || f.Size > 16<<20 || !digestPattern.MatchString(f.Digest) {
			return fmt.Errorf("invalid_manifest")
		}
		seen[f.URI] = true
		total += f.Size
	}
	if !seen[s.URI] || len(s.Resources) > 512 || total > 16<<20 {
		return fmt.Errorf("invalid_manifest")
	}
	return nil
}
func ApprovalDigest(s Skill, origin string) (string, error) {
	if Validate(s) != nil || s.Dynamic {
		return "", fmt.Errorf("not content bound")
	}
	s.Resources = append([]File(nil), s.Resources...)
	sort.Slice(s.Resources, func(i, j int) bool { return s.Resources[i].URI < s.Resources[j].URI })
	b, err := protocol.CanonicalJSON(struct {
		Skill  Skill
		Origin string
	}{s, origin})
	if err != nil {
		return "", err
	}
	return protocol.Digest(b), nil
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
	TTLMs      int     `json:"ttlMs"`
}
type GetResult struct {
	mcp.ResultBase
	ResultType string `json:"resultType"`
	Skill      Skill  `json:"skill"`
	CacheScope string `json:"cacheScope"`
	TTLMs      int    `json:"ttlMs"`
}

func Register(s *mcp.Server, p Provider) error { return RegisterWithTTL(s, p, 0) }
func RegisterWithTTL(s *mcp.Server, p Provider, ttl int) error {
	if ttl < 0 {
		return fmt.Errorf("invalid TTL")
	}
	RegisterResource(s, p)
	scope := "private"
	if c, ok := p.(interface{ CacheScope() string }); ok && c.CacheScope() == "public" {
		scope = "public"
	}
	if err := mcp.AddReceivingCustomMethod(s, "skills/list", func(ctx context.Context, _ *mcp.ServerSession, _ *Params) (*ListResult, error) {
		entries, err := p.List(ctx)
		if entries == nil {
			entries = []Skill{}
		}
		sort.Slice(entries, func(i, j int) bool { return entries[i].URI < entries[j].URI })
		return &ListResult{ResultType: "complete", Skills: entries, CacheScope: scope, TTLMs: ttl}, err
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
				return &GetResult{ResultType: "complete", Skill: entry, CacheScope: scope, TTLMs: ttl}, nil
			}
		}
		return nil, fmt.Errorf("skill not found")
	})
}

func validFrontmatter(fm map[string]any) bool {
	name, ok := fm["name"].(string)
	if !ok || len(name) > 64 || !namePattern.MatchString(name) {
		return false
	}
	desc, ok := fm["description"].(string)
	if !ok || len(desc) == 0 || utf8.RuneCountInString(desc) > 1024 {
		return false
	}
	for _, k := range []string{"license", "compatibility", "allowed-tools"} {
		if v, ok := fm[k]; ok {
			str, ok := v.(string)
			if !ok || k == "compatibility" && utf8.RuneCountInString(str) > 500 {
				return false
			}
		}
	}
	if m, ok := fm["metadata"]; ok {
		obj, ok := m.(map[string]any)
		if !ok {
			return false
		}
		for _, v := range obj {
			if _, ok := v.(string); !ok {
				return false
			}
		}
	}
	return jsonValue(fm)
}

func skillGuard(uri string) error {
	if err := resources.Guard(uri, "skill"); err != nil {
		return err
	}
	u, err := url.Parse(uri)
	if err != nil || u.RawQuery != "" || u.ForceQuery || strings.Contains(strings.ToLower(u.EscapedPath()), "%2f") {
		return fmt.Errorf("invalid skill URI")
	}
	for _, p := range strings.Split(strings.TrimPrefix(u.Path, "/"), "/") {
		if p == "" && u.Path != "" {
			return fmt.Errorf("empty path segment")
		}
	}
	return nil
}

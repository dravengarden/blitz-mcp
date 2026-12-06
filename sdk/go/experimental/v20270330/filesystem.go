package v20270330

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/resources"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"sync"
)

type FileContents struct {
	MIMEType string  `json:"mimeType,omitempty"`
	Text     *string `json:"text,omitempty"`
	Blob     *[]byte `json:"blob,omitempty"`
}
type FileRecord struct {
	URI      string
	Revision string
	Contents FileContents
}
type Filesystem struct {
	mu       sync.Mutex
	files    map[string]FileRecord
	Root     string
	MaxBytes int64
}
type Change struct {
	URI              string `json:"uri"`
	Effect           string `json:"effect"`
	Revision         string `json:"revision,omitempty"`
	PreviousRevision string `json:"previousRevision,omitempty"`
}

func (f *Filesystem) Stat(ctx context.Context, uri string) (FileRecord, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return FileRecord{}, err
	}
	if err := resources.GuardRoot(f.Root, uri, 0, f.MaxBytes); err != nil {
		return FileRecord{}, err
	}
	r, ok := f.files[uri]
	if !ok {
		return FileRecord{}, fmt.Errorf("not_found")
	}
	return cloneRecord(r), nil
}
func cloneRecord(r FileRecord) FileRecord {
	if r.Contents.Text != nil {
		s := *r.Contents.Text
		r.Contents.Text = &s
	}
	if r.Contents.Blob != nil {
		b := append([]byte{}, (*r.Contents.Blob)...)
		r.Contents.Blob = &b
	}
	return r
}
func (f *Filesystem) Write(ctx context.Context, uri string, c FileContents, match, none *string) (Change, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return Change{}, err
	}
	if (c.Text == nil) == (c.Blob == nil) {
		return Change{}, fmt.Errorf("invalid contents")
	}
	var size int
	if c.Text != nil {
		size = len(*c.Text)
	} else {
		size = len(*c.Blob)
	}
	if err := resources.GuardRoot(f.Root, uri, int64(size), f.MaxBytes); err != nil {
		return Change{}, err
	}
	var current *string
	old, exists := f.files[uri]
	if exists {
		current = &old.Revision
	}
	if err := CheckRevision("resources/write", current, match, none); err != nil {
		return Change{}, err
	}
	var rev [16]byte
	if _, err := rand.Read(rev[:]); err != nil {
		return Change{}, err
	}
	next := hex.EncodeToString(rev[:])
	if f.files == nil {
		f.files = map[string]FileRecord{}
	}
	f.files[uri] = cloneRecord(FileRecord{URI: uri, Revision: next, Contents: c})
	effect := "created"
	if exists {
		effect = "updated"
	}
	return Change{URI: uri, Effect: effect, Revision: next, PreviousRevision: old.Revision}, nil
}
func (f *Filesystem) Delete(ctx context.Context, uri, match string) (Change, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return Change{}, err
	}
	if err := resources.GuardRoot(f.Root, uri, 0, f.MaxBytes); err != nil {
		return Change{}, err
	}
	old, ok := f.files[uri]
	if !ok {
		return Change{}, fmt.Errorf("not_found")
	}
	if err := CheckRevision("resources/delete", &old.Revision, &match, nil); err != nil {
		return Change{}, err
	}
	delete(f.files, uri)
	return Change{URI: uri, Effect: "deleted", PreviousRevision: old.Revision}, nil
}

type FSParams struct {
	mcp.ParamsBase
	URI         string       `json:"uri"`
	Contents    FileContents `json:"contents,omitempty"`
	IfMatch     *string      `json:"ifMatch,omitempty"`
	IfNoneMatch *string      `json:"ifNoneMatch,omitempty"`
}
type StatResult struct {
	mcp.ResultBase
	ResultType string        `json:"resultType"`
	Resource   *mcp.Resource `json:"resource"`
	Revision   string        `json:"revision"`
	mcp.Cacheable
}
type ChangeResult struct {
	mcp.ResultBase
	ResultType string        `json:"resultType"`
	Changes    []Change      `json:"changes"`
	Resource   *mcp.Resource `json:"resource,omitempty"`
	Revision   string        `json:"revision,omitempty"`
}

func RegisterFilesystem(s *mcp.Server, enabled bool, f *Filesystem, allow func(context.Context, string, string) bool) error {
	if !enabled {
		return fmt.Errorf("preview disabled")
	}
	if f == nil || allow == nil {
		return fmt.Errorf("missing filesystem or authorization")
	}
	if err := mcp.AddReceivingCustomMethod(s, "resources/stat", func(ctx context.Context, _ *mcp.ServerSession, p *FSParams) (*StatResult, error) {
		if !allow(ctx, "resources/stat", p.URI) {
			return nil, fmt.Errorf("not found")
		}
		r, err := f.Stat(ctx, p.URI)
		if err != nil {
			return nil, err
		}
		return &StatResult{ResultType: "complete", Resource: &mcp.Resource{URI: r.URI, Name: r.URI, MIMEType: r.Contents.MIMEType}, Revision: r.Revision, Cacheable: mcp.Cacheable{CacheScope: "private"}}, nil
	}); err != nil {
		return err
	}
	for _, method := range []string{"resources/write", "resources/delete"} {
		if err := mcp.AddReceivingCustomMethod(s, method, func(ctx context.Context, _ *mcp.ServerSession, p *FSParams) (*ChangeResult, error) {
			if !allow(ctx, method, p.URI) {
				return nil, fmt.Errorf("not found")
			}
			var change Change
			var err error
			if method == "resources/write" {
				change, err = f.Write(ctx, p.URI, p.Contents, p.IfMatch, p.IfNoneMatch)
			} else {
				if p.IfMatch == nil || p.IfNoneMatch != nil {
					return nil, fmt.Errorf("invalid precondition")
				}
				change, err = f.Delete(ctx, p.URI, *p.IfMatch)
			}
			if err != nil {
				return nil, err
			}
			result := &ChangeResult{ResultType: "complete", Changes: []Change{change}}
			if method == "resources/write" {
				result.Resource = &mcp.Resource{URI: p.URI, Name: p.URI, MIMEType: p.Contents.MIMEType}
				result.Revision = change.Revision
			}
			return result, nil
		}); err != nil {
			return err
		}
	}
	return nil
}

package v20270330

import (
	"encoding/json"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"net/url"
	"strings"
)

// RestoredMeta exposes the draft metadata on embedded request/result types.
type RestoredMeta struct {
	Meta mcp.Meta `json:"_meta,omitempty"`
}
type UploadTarget struct {
	FileID      string            `json:"fileId"`
	URL         string            `json:"url,omitempty"`
	Path        string            `json:"path,omitempty"`
	Method      string            `json:"method,omitempty"`
	Headers     map[string]string `json:"headers,omitempty"`
	Credentials string            `json:"credentials"`
	ExpiresAt   string            `json:"expiresAt,omitempty"`
}
type UploadRequired struct {
	mcp.ResultBase
	ResultType   string         `json:"resultType"`
	Uploads      []UploadTarget `json:"uploads"`
	RequestState string         `json:"requestState,omitempty"`
}

func NewUploadRequired(targets []UploadTarget, state string) (*UploadRequired, error) {
	if len(targets) == 0 || state == "" {
		return nil, fmt.Errorf("empty upload plan")
	}
	seen := map[string]bool{}
	for _, t := range targets {
		if t.FileID == "" || seen[t.FileID] || (t.URL == "") == (t.Path == "") || t.Credentials != "omit" && t.Credentials != "include" {
			return nil, fmt.Errorf("invalid upload target")
		}
		seen[t.FileID] = true
		if t.URL != "" {
			u, e := url.Parse(t.URL)
			if e != nil || u.Scheme != "https" || u.Host == "" || u.User != nil {
				return nil, fmt.Errorf("invalid upload URL")
			}
		}
		if t.Path != "" && (!strings.HasPrefix(t.Path, "/") || strings.HasPrefix(t.Path, "//")) {
			return nil, fmt.Errorf("invalid upload path")
		}
		if t.Method != "" && t.Method != "PUT" && t.Method != "POST" {
			return nil, fmt.Errorf("invalid upload method")
		}
	}
	return &UploadRequired{ResultType: "upload_required", Uploads: targets, RequestState: state}, nil
}

type CreateMessageRequestParams struct {
	RestoredMeta
	Messages  []SamplingMessage `json:"messages"`
	MaxTokens int               `json:"maxTokens"`
}
type ElicitRequestFormParams = mcp.ElicitParams
type ElicitRequestURLParams = mcp.ElicitParams
type ElicitResult = mcp.ElicitResult
type ListRootsResult struct {
	RestoredMeta
	Roots []Root `json:"roots"`
}
type Root struct {
	URI  string `json:"uri"`
	Name string `json:"name,omitempty"`
}

type SamplingMessage struct {
	Role    string          `json:"role"`
	Content json.RawMessage `json:"content"`
}

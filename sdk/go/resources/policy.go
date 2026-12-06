package resources

import (
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"io/fs"
	"net/url"
	"strings"
)

// GuardRoot constrains a resource URI to the configured scheme, authority,
// root directory and decoded payload byte budget.
func GuardRoot(root, uri string, size, maxBytes int64) error {
	u, e := url.Parse(uri)
	r, f := url.Parse(root)
	if e != nil || f != nil || u.Scheme != r.Scheme || u.Host != r.Host {
		return fmt.Errorf("scheme_or_authority")
	}
	rest, ok := strings.CutPrefix(u.Path, strings.TrimSuffix(r.Path, "/")+"/")
	if !ok || !fs.ValidPath(rest) || rest == "." || Guard(uri, r.Scheme) != nil {
		return fmt.Errorf("outside_root")
	}
	if size < 0 || maxBytes < 0 || size > maxBytes {
		return fmt.Errorf("size_limit")
	}
	return nil
}

// OverflowLink returns a compact tool result referencing the stored bytes.
func OverflowLink(uri string, size int64, isError bool) *mcp.CallToolResult {
	return &mcp.CallToolResult{IsError: isError, Content: []mcp.Content{&mcp.ResourceLink{URI: uri, Name: "Full result", MIMEType: "application/json", Size: &size}}, StructuredContent: map[string]any{"overflow": true, "sizeBytes": size}}
}

// EncodeResult computes the byte budget over the complete canonical wire result.
func EncodeResult(result any, threshold int) ([]byte, bool, error) {
	b, err := protocol.CompactJSON(result)
	if err != nil {
		return nil, false, err
	}
	return b, len(b) > threshold, nil
}

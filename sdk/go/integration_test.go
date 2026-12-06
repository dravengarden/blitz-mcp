package blitz_test

import (
	"context"
	"github.com/dravengarden/blitz-mcp/sdk/go/client"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/dravengarden/blitz-mcp/sdk/go/skills"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"net/http"
	"net/http/httptest"
	"testing"
	"testing/fstest"
)

type echo struct {
	Text string `json:"text"`
}

func TestRoundTrip(t *testing.T) {
	ctx := context.Background()
	s := protocol.NewServer("test", "1", nil)
	protocol.AddTool(s, &mcp.Tool{Name: "echo"}, func(_ context.Context, _ *mcp.CallToolRequest, in echo) (*mcp.CallToolResult, echo, error) {
		return nil, in, nil
	})
	httpServer := httptest.NewServer(mcp.NewStreamableHTTPHandler(func(_ *http.Request) *mcp.Server { return s }, &mcp.StreamableHTTPOptions{Stateless: true}))
	defer httpServer.Close()
	c, err := client.New("test", "1", false)
	if err != nil {
		t.Fatal(err)
	}
	a, b := mcp.NewInMemoryTransports()
	ss, err := s.Connect(ctx, a, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = ss.Close() }()
	for _, transport := range []mcp.Transport{b, &mcp.StreamableClientTransport{Endpoint: httpServer.URL}} {
		cs, err := c.Connect(ctx, transport, &mcp.ClientSessionOptions{ProtocolVersion: protocol.Version})
		if err != nil {
			t.Fatal(err)
		}
		result, err := cs.CallTool(ctx, &mcp.CallToolParams{Name: "echo", Arguments: echo{Text: "hello"}})
		if err != nil || result.IsError {
			t.Fatalf("echo: %v", err)
		}
		if err = cs.Close(); err != nil {
			t.Fatal(err)
		}
	}
}
func TestManifest(t *testing.T) {
	data := []byte("---\nname: demo\ndescription: Example\n---\nHello\n")
	entry, err := skills.Manifest(context.Background(), fstest.MapFS{"SKILL.md": &fstest.MapFile{Data: data}}, "skill://demo")
	if err != nil {
		t.Fatal(err)
	}
	if err = skills.Verify(entry, "skill://demo/SKILL.md", data); err != nil {
		t.Fatal(err)
	}
	if err = skills.Verify(entry, "skill://demo/SKILL.md", []byte("different")); err == nil {
		t.Fatal("accepted drift")
	}
}

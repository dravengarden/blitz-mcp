package main

import (
	"context"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"log"
)

type Echo struct {
	Text string `json:"text"`
}

func main() {
	s := protocol.NewServer("blitz-interop", "2.0.0", nil)
	protocol.AddTool(s, &mcp.Tool{Name: "echo"}, func(_ context.Context, _ *mcp.CallToolRequest, in Echo) (*mcp.CallToolResult, Echo, error) {
		return nil, in, nil
	})
	if err := s.Run(context.Background(), &mcp.StdioTransport{}); err != nil {
		log.Fatal(err)
	}
}

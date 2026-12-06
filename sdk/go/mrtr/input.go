package mrtr

import (
	"context"
	"fmt"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"net/url"
)

func Form(id, message, state string, schema any) (*mcp.CallToolResult, error) {
	if id == "" || message == "" || state == "" || schema == nil {
		return nil, fmt.Errorf("invalid form request")
	}
	return &mcp.CallToolResult{InputRequests: mcp.InputRequestMap{id: &mcp.ElicitParams{Mode: "form", Message: message, RequestedSchema: schema}}, RequestState: state}, nil
}
func URL(id, message, state, target string) (*mcp.CallToolResult, error) {
	u, err := url.Parse(target)
	if err != nil || u.Scheme != "https" || u.Host == "" || u.User != nil || id == "" || message == "" || state == "" {
		return nil, fmt.Errorf("invalid URL request")
	}
	return &mcp.CallToolResult{InputRequests: mcp.InputRequestMap{id: &mcp.ElicitParams{Mode: "url", Message: message, URL: target, ElicitationID: id}}, RequestState: state}, nil
}

// Call drives manual MRTR when the SDK's automatic middleware is disabled.
func Call(ctx context.Context, s *mcp.ClientSession, p mcp.CallToolParams, maxRounds int, respond func(context.Context, mcp.InputRequestMap) (mcp.InputResponseMap, error)) (*mcp.CallToolResult, error) {
	for range maxRounds {
		r, err := s.CallTool(ctx, &p)
		if err != nil {
			return nil, err
		}
		if !r.NeedsInput() {
			return r, nil
		}
		if respond == nil {
			return nil, fmt.Errorf("input handler required")
		}
		p.InputResponses, err = respond(ctx, r.InputRequests)
		if err != nil {
			return nil, err
		}
		p.RequestState = r.RequestState
	}
	return nil, fmt.Errorf("MRTR round limit")
}

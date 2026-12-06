package tasks

import (
	"encoding/json"
	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// IsCreated reports whether a call result carries the task alternate result.
// SDK v1.9 preserves resultType and metadata but not extension-specific fields.
func IsCreated(r *mcp.CallToolResult) bool {
	if r == nil {
		return false
	}
	b, err := json.Marshal(r)
	if err != nil {
		return false
	}
	var v struct {
		ResultType string `json:"resultType"`
	}
	return json.Unmarshal(b, &v) == nil && v.ResultType == "task"
}

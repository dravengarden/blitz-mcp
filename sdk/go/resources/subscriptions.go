package resources

import (
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"slices"
)

const SubscriptionID = "io.modelcontextprotocol/subscriptionId"

type Filters struct {
	ToolsListChanged      bool     `json:"toolsListChanged,omitempty"`
	PromptsListChanged    bool     `json:"promptsListChanged,omitempty"`
	ResourcesListChanged  bool     `json:"resourcesListChanged,omitempty"`
	ResourceSubscriptions []string `json:"resourceSubscriptions,omitempty"`
}

func Intersect(requested, supported Filters) Filters {
	out := Filters{ToolsListChanged: requested.ToolsListChanged && supported.ToolsListChanged, PromptsListChanged: requested.PromptsListChanged && supported.PromptsListChanged, ResourcesListChanged: requested.ResourcesListChanged && supported.ResourcesListChanged}
	for _, uri := range requested.ResourceSubscriptions {
		if slices.Contains(supported.ResourceSubscriptions, uri) && !slices.Contains(out.ResourceSubscriptions, uri) {
			out.ResourceSubscriptions = append(out.ResourceSubscriptions, uri)
		}
	}
	return out
}
func (f Filters) Allows(method, uri string) bool {
	switch method {
	case "notifications/tools/list_changed":
		return f.ToolsListChanged
	case "notifications/prompts/list_changed":
		return f.PromptsListChanged
	case "notifications/resources/list_changed":
		return f.ResourcesListChanged
	case "notifications/resources/updated":
		return slices.Contains(f.ResourceSubscriptions, uri)
	default:
		return false
	}
}

// SubscriptionMeta reads the SDK's stream-correlated notification identifier.
func SubscriptionMeta(p mcp.Params) any {
	if p == nil {
		return nil
	}
	return p.GetMeta()[SubscriptionID]
}

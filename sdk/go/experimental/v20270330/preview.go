// Package v20270330 exposes opt-in draft extension negotiation.
package v20270330

import "slices"

const Version = "2027-03-30"

func Negotiate(preview bool, local, peer []string) []string {
	out := []string{}
	if !preview {
		return out
	}
	for _, name := range local {
		switch name {
		case "io.modelcontextprotocol/files", "io.modelcontextprotocol/interceptors", "io.modelcontextprotocol/events", "io.modelcontextprotocol/variants", "io.modelcontextprotocol/filesystems":
			if slices.Contains(peer, name) && !slices.Contains(out, name) {
				out = append(out, name)
			}
		}
	}
	slices.Sort(out)
	return out
}

// Methods maps preview RPC names to their negotiated capability.
func Methods() map[string]string {
	return map[string]string{"events/list": "io.modelcontextprotocol/events", "events/poll": "io.modelcontextprotocol/events", "events/stream": "io.modelcontextprotocol/events", "resources/stat": "io.modelcontextprotocol/filesystems", "resources/write": "io.modelcontextprotocol/filesystems", "resources/delete": "io.modelcontextprotocol/filesystems", "interceptors/list": "io.modelcontextprotocol/interceptors"}
}

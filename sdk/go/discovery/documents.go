package discovery

import (
	"encoding/json"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"net/http"
	"net/url"
	"regexp"
	"strings"
)

const CardSchema = "https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json"
const RegistrySchema = "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json"

type Remote struct {
	Type              string         `json:"type"`
	URL               string         `json:"url"`
	SupportedVersions []string       `json:"supportedProtocolVersions,omitempty"`
	Extensions        map[string]any `json:"extensionsInfo,omitempty"`
}
type ServerCard struct {
	Schema      string   `json:"$schema"`
	Name        string   `json:"name"`
	Version     string   `json:"version"`
	Description string   `json:"description"`
	Remotes     []Remote `json:"remotes"`
}

var namePattern = regexp.MustCompile(`^[A-Za-z0-9.-]+/[A-Za-z0-9._-]+$`)

func httpsURL(s string) bool {
	u, e := url.Parse(s)
	return e == nil && u.Scheme == "https" && u.Host != "" && u.User == nil && u.Fragment == ""
}
func (c ServerCard) Validate() error {
	if c.Schema != CardSchema || !namePattern.MatchString(c.Name) || len(c.Name) > 200 || c.Version == "" || c.Description == "" || len(c.Remotes) == 0 {
		return fmt.Errorf("invalid server card")
	}
	for _, r := range c.Remotes {
		if r.Type != "streamable-http" || !httpsURL(r.URL) || len(r.SupportedVersions) > 1 || len(r.SupportedVersions) == 1 && r.SupportedVersions[0] != protocol.Version {
			return fmt.Errorf("invalid remote")
		}
	}
	return nil
}

type CatalogEntry struct {
	Identifier string      `json:"identifier"`
	Type       string      `json:"type"`
	URL        string      `json:"url,omitempty"`
	Data       *ServerCard `json:"data,omitempty"`
}
type AICatalog struct {
	Version string         `json:"specVersion"`
	Entries []CatalogEntry `json:"entries"`
}

var identifier = regexp.MustCompile(`^urn:air:[^:]+:mcp:[^:]+$`)

func (c AICatalog) Validate() error {
	if c.Version != "1.0" || c.Entries == nil {
		return fmt.Errorf("invalid catalog")
	}
	for _, e := range c.Entries {
		if !identifier.MatchString(e.Identifier) || e.Type != "application/mcp-server-card+json" || (e.Data == nil) == (e.URL == "") {
			return fmt.Errorf("invalid entry")
		}
		if e.Data != nil {
			if err := e.Data.Validate(); err != nil {
				return err
			}
		} else if !httpsURL(e.URL) {
			return fmt.Errorf("invalid URL")
		}
	}
	return nil
}

type RegistryServer struct {
	Schema      string   `json:"$schema"`
	Name        string   `json:"name"`
	Version     string   `json:"version"`
	Description string   `json:"description"`
	Remotes     []Remote `json:"remotes"`
}

func (c RegistryServer) Validate() error {
	if c.Schema != RegistrySchema || len(c.Description) > 100 {
		return fmt.Errorf("invalid registry manifest")
	}
	return (ServerCard{Schema: CardSchema, Name: c.Name, Version: c.Version, Description: c.Description, Remotes: c.Remotes}).Validate()
}
func Mount(mux *http.ServeMux, mcpPath string, card ServerCard, catalog AICatalog) error {
	if err := card.Validate(); err != nil {
		return err
	}
	if err := catalog.Validate(); err != nil {
		return err
	}
	for path, data := range map[string]any{strings.TrimSuffix(mcpPath, "/") + "/server-card": card, "/.well-known/ai-catalog.json": catalog} {
		b, err := json.Marshal(data)
		if err != nil {
			return err
		}
		mux.HandleFunc("GET "+path, func(w http.ResponseWriter, _ *http.Request) {
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write(b)
		})
	}
	return nil
}

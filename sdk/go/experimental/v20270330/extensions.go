package v20270330

import (
	"encoding/base64"
	"fmt"
	"net/url"
	"slices"
	"sort"
	"strings"
)

type FileInput struct {
	ID       string  `json:"id"`
	Name     string  `json:"name,omitempty"`
	MIMEType string  `json:"mimeType"`
	Size     int64   `json:"size"`
	Data     *string `json:"data,omitempty"`
}

func UploadPlan(files []FileInput, maxSize int64, supported bool) ([]string, error) {
	out := []string{}
	seen := map[string]bool{}
	for _, f := range files {
		if f.ID == "" || f.Size < 0 || f.MIMEType == "" {
			return nil, fmt.Errorf("invalid_file")
		}
		if seen[f.ID] {
			return nil, fmt.Errorf("duplicate_file_id")
		}
		seen[f.ID] = true
		if f.Size > maxSize {
			return nil, fmt.Errorf("size_limit")
		}
		if f.Data != nil {
			b, err := base64.StdEncoding.Strict().DecodeString(*f.Data)
			if err != nil || int64(len(b)) != f.Size {
				return nil, fmt.Errorf("size_mismatch")
			}
		} else if f.Size > 0 {
			if !supported {
				return nil, fmt.Errorf("unsupported")
			}
			out = append(out, f.ID)
		}
	}
	return out, nil
}

type Hook struct {
	Events []string `json:"events"`
	Phase  string   `json:"phase"`
}
type Interceptor struct {
	Name         string `json:"name"`
	Type         string `json:"type"`
	Hooks        []Hook `json:"hooks"`
	PriorityHint any    `json:"priorityHint,omitempty"`
}

func priority(i Interceptor, phase string) float64 {
	switch x := i.PriorityHint.(type) {
	case float64:
		return x
	case map[string]any:
		n, _ := x[phase].(float64)
		return n
	}
	return 0
}
func OrderInterceptors(items []Interceptor, event, phase string) ([]string, []string) {
	validators := []string{}
	mutators := []Interceptor{}
	for _, i := range items {
		for _, h := range i.Hooks {
			if h.Phase == phase && (slices.Contains(h.Events, event) || slices.Contains(h.Events, "*")) {
				switch i.Type {
				case "validation":
					validators = append(validators, i.Name)
				case "mutation":
					mutators = append(mutators, i)
				}
				break
			}
		}
	}
	slices.Sort(validators)
	sort.Slice(mutators, func(i, j int) bool {
		a, b := priority(mutators[i], phase), priority(mutators[j], phase)
		if a == b {
			return mutators[i].Name < mutators[j].Name
		}
		return a < b
	})
	names := []string{}
	for _, i := range mutators {
		names = append(names, i.Name)
	}
	return validators, names
}

type Event struct {
	ID        string `json:"eventId"`
	Name      string `json:"name"`
	Timestamp string `json:"timestamp"`
	Data      any    `json:"data"`
}

func FilterEvents(name string, seen []string, events []Event, validate func(any) bool) ([]Event, []string) {
	seen = append([]string{}, seen...)
	out := []Event{}
	for _, e := range events {
		if e.Name == name && !slices.Contains(seen, e.ID) && validate(e.Data) {
			seen = append(seen, e.ID)
			out = append(out, e)
		}
	}
	slices.Sort(seen)
	return out, seen
}
func SelectVariant(available []string, selected string) (string, error) {
	if len(available) == 0 {
		return "", fmt.Errorf("invalid_variants")
	}
	seen := map[string]bool{}
	for _, v := range available {
		if seen[v] {
			return "", fmt.Errorf("invalid_variants")
		}
		seen[v] = true
	}
	if selected == "" {
		selected = available[0]
	}
	if !seen[selected] {
		return "", fmt.Errorf("unknown_variant")
	}
	return selected, nil
}
func CheckRevision(method string, current, match, none *string) error {
	if method != "resources/write" && method != "resources/delete" {
		return fmt.Errorf("unsupported")
	}
	if (match == nil) == (none == nil) || none != nil && (*none != "*" || method == "resources/delete") {
		return fmt.Errorf("invalid_precondition")
	}
	if none != nil {
		if current != nil {
			return fmt.Errorf("already_exists")
		}
		return nil
	}
	if current == nil {
		return fmt.Errorf("not_found")
	}
	if *current != *match {
		return fmt.Errorf("revision_mismatch")
	}
	return nil
}
func CheckCIMD(draft, clientID, requested, fetched string, status int, redirected bool) error {
	if draft != "03" {
		return fmt.Errorf("unsupported_draft")
	}
	u, err := url.Parse(clientID)
	if err != nil || u.Scheme != "https" || u.Host == "" || u.User != nil || u.Fragment != "" {
		return fmt.Errorf("invalid_document")
	}
	for _, p := range strings.Split(u.Path, "/") {
		if p == "." || p == ".." {
			return fmt.Errorf("invalid_document")
		}
	}
	if clientID != requested || clientID != fetched {
		return fmt.Errorf("identifier_mismatch")
	}
	if status != 200 || redirected {
		return fmt.Errorf("invalid_fetch")
	}
	return nil
}

package blitz_test

import (
	"context"
	"encoding/base64"
	"fmt"
	"io/fs"
	"net/http"
	"slices"
	"sort"
	"strings"
	"testing"
	"testing/fstest"
	"time"

	"github.com/dravengarden/blitz-mcp/sdk/go/discovery"
	"github.com/dravengarden/blitz-mcp/sdk/go/experimental/v20270330"
	"github.com/dravengarden/blitz-mcp/sdk/go/mrtr"
	"github.com/dravengarden/blitz-mcp/sdk/go/observability"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/dravengarden/blitz-mcp/sdk/go/resources"
	"github.com/dravengarden/blitz-mcp/sdk/go/skills"
	"github.com/dravengarden/blitz-mcp/sdk/go/tasks"
	"github.com/dravengarden/blitz-mcp/sdk/go/ui"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/santhosh-tekuri/jsonschema/v6"
	"github.com/yosida95/uritemplate/v3"
)

func contents(v any) []byte {
	m := obj(v)
	if s, yes := m["text"].(string); yes {
		return []byte(s)
	}
	b, e := base64.StdEncoding.DecodeString(str(m["blob"]))
	if e != nil {
		panic(e)
	}
	return b
}
func sortedObjects(a []any, key string) {
	sort.Slice(a, func(i, j int) bool { return str(obj(a[i])[key]) < str(obj(a[j])[key]) })
}
func behavior(t *testing.T, c *jsonschema.Compiler, op string, d object) any {
	t.Helper()
	switch op {
	case "skills.frontmatter":
		fm, err := skills.Frontmatter([]byte(str(d["text"])))
		if err != nil || fm["name"] != d["directory"] {
			return no("invalid_frontmatter")
		}
		return object{"ok": true, "frontmatter": fm}
	case "skills.manifest":
		source := fstest.MapFS{}
		for name, v := range obj(d["files"]) {
			source[name] = &fstest.MapFile{Data: contents(v)}
		}
		if !fs.ValidPath(str(d["skillPath"])) {
			return no("invalid_skill")
		}
		entry, err := skills.Manifest(context.Background(), source, "skill://"+str(d["skillPath"]))
		if err != nil {
			return no("invalid_skill")
		}
		return object{"ok": true, "skill": entry}
	case "skills.verify":
		s := decode[skills.Skill](d["skill"])
		if err := skills.Verify(s, str(d["uri"]), contents(d["contents"])); err != nil {
			return no(err.Error())
		}
		return ok()
	case "skills.approval":
		a, e := skills.ApprovalDigest(decode[skills.Skill](d["approved"]), str(d["approvedOrigin"]))
		b, f := skills.ApprovalDigest(decode[skills.Skill](d["current"]), str(d["currentOrigin"]))
		return e == nil && f == nil && a == b
	case "skills.catalog":
		catalog := skills.Catalog{}
		for _, raw := range arr(d["entries"]) {
			e := obj(raw)
			source := skills.Source{Provider: fixtureProvider{entry: decode[skills.Skill](e["skill"])}}
			if principals, yes := e["principals"]; yes {
				source.Allow = func(context.Context) bool { return slices.Contains(arr(principals), d["principal"]) }
			}
			catalog = append(catalog, source)
		}
		visible, err := catalog.List(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		scope := catalog.CacheScope()
		if d["tenantFiltered"] == true {
			scope = "private"
		}
		out := object{"resultType": "complete", "ttlMs": d["ttlMs"], "cacheScope": scope}
		if d["method"] == "skills/list" {
			out["skills"] = visible
			return out
		}
		for _, entry := range visible {
			if entry.URI == d["uri"] {
				out["skill"] = entry
				return out
			}
		}
		return no("not_found")
	case "skills.directory":
		if d["directoryRead"] != true {
			return no("unsupported")
		}
		if d["mimeType"] != "inode/directory" {
			return no("not_directory")
		}
		children := skills.DirectoryChildren(str(d["uri"]), decode[[]*mcp.Resource](d["resources"]))
		return object{"resultType": "complete", "ttlMs": d["ttlMs"], "cacheScope": d["cacheScope"], "resources": children}
	case "resources.resolve":
		for _, r := range arr(d["static"]) {
			if obj(r)["uri"] == d["uri"] {
				return object{"ok": true, "route": "static", "contents": obj(r)["contents"]}
			}
		}
		for _, r := range arr(d["templates"]) {
			v := obj(r)
			tmpl, e := uritemplate.New(str(v["uriTemplate"]))
			if e != nil {
				t.Fatal(e)
			}
			vars := uritemplate.Values{}
			for k, x := range obj(v["variables"]) {
				vars[k] = uritemplate.Value{T: uritemplate.ValueTypeString, V: []string{fmt.Sprint(x)}}
			}
			expanded, e := tmpl.Expand(vars)
			if e != nil {
				t.Fatal(e)
			}
			if expanded == d["uri"] {
				return object{"ok": true, "route": "template", "contents": v["contents"]}
			}
		}
		return no("not_found")
	case "resources.guard":
		if err := resources.GuardRoot(str(d["root"]), str(d["uri"]), int64(len(contents(d["contents"]))), num(d["maxBytes"])); err != nil {
			return no(err.Error())
		}
		return ok()
	case "resources.cache":
		return resources.Fresh(time.UnixMilli(num(d["receivedAtMs"])), time.UnixMilli(num(d["nowMs"])), time.Duration(num(d["ttlMs"]))*time.Millisecond, str(d["cacheScope"]), str(d["principal"]), str(d["cachedFor"]))
	case "resources.overflow":
		b, overflow, e := resources.EncodeResult(d["result"], int(num(d["thresholdBytes"])))
		if e != nil {
			t.Fatal(e)
		}
		if !overflow {
			return object{"result": d["result"], "stored": nil}
		}
		result := decode[object](resources.OverflowLink(str(d["uri"]), int64(len(b)), obj(d["result"])["isError"] == true))
		result["resultType"] = "complete"
		if v, yes := obj(d["result"])["isError"]; yes {
			result["isError"] = v
		}
		return object{"result": result, "stored": object{"resultType": "complete", "ttlMs": d["ttlMs"], "cacheScope": d["cacheScope"], "contents": []any{object{"uri": d["uri"], "mimeType": "application/json", "text": string(b)}}}}
	case "resources.subscription":
		accepted := resources.Intersect(decode[resources.Filters](d["requested"]), decode[resources.Filters](d["supported"]))
		notify := func(method string, p object) object {
			p["_meta"] = object{resources.SubscriptionID: d["id"]}
			return object{"jsonrpc": "2.0", "method": method, "params": p}
		}
		out := []any{notify("notifications/subscriptions/acknowledged", object{"notifications": accepted})}
		for _, raw := range arr(d["events"]) {
			event := obj(raw)
			method := str(event["method"])
			uri := str(event["uri"])
			if accepted.Allows(method, uri) {
				p := object{}
				if method == "notifications/resources/updated" {
					p["uri"] = uri
				}
				out = append(out, notify(method, p))
			}
		}
		return out
	case "discovery.headers":
		h := discovery.Headers(decode[discovery.Request](d["request"]))
		if received, yes := d["received"]; yes {
			headers := http.Header{}
			for k, v := range obj(received) {
				headers.Set(k, str(v))
			}
			if discovery.CheckHeaders(h, headers) != nil {
				return no("header_mismatch")
			}
		}
		return object{"ok": true, "headers": h}
	case "discovery.tools":
		a := arr(d["tools"])
		sortedObjects(a, "name")
		seen := map[string]bool{}
		size := 0
		for _, r := range a {
			v := obj(r)
			name := str(v["name"])
			if seen[name] {
				return no("duplicate_name")
			}
			seen[name] = true
			for _, k := range []string{"inputSchema", "outputSchema"} {
				if s, yes := v[k]; yes {
					cc := jsonschema.NewCompiler()
					if e := cc.AddResource("https://example.test/schema", s); e != nil {
						return no("invalid_schema")
					}
					if _, e := cc.Compile("https://example.test/schema"); e != nil {
						return no("invalid_schema")
					}
					b, e := protocol.CanonicalJSON(s)
					if e != nil {
						t.Fatal(e)
					}
					size += len(b)
				}
			}
		}
		if _, e := discovery.Tools(decode[[]*mcp.Tool](a), int(num(d["schemaBudgetBytes"]))); e != nil {
			return no("schema_budget")
		}
		return object{"ok": true, "tools": a, "schemaBytes": size}
	case "mrtr.continuation":
		if d["authenticated"] != true {
			return no("invalid_continuation")
		}
		claims := decode[mrtr.Claims](d["claims"])
		codec, e := mrtr.NewCodec(make([]byte, 32))
		if e != nil {
			t.Fatal(e)
		}
		token, e := codec.Encode(claims)
		if e != nil {
			t.Fatal(e)
		}
		_, e = codec.Decode(token, str(d["principal"]), str(d["method"]), str(d["name"]), time.UnixMilli(num(d["nowMs"])))
		if e == nil {
			return ok()
		}
		return no(e.Error())
	case "tasks.transition":
		task := tasks.Task[any]{Status: str(d["status"]), CancelRequested: d["cancelRequested"] == true}
		out := []any{}
		for _, raw := range arr(d["actions"]) {
			a := obj(raw)
			var e error
			if a["event"] == "tasks/update" {
				task.InputRequests = object{}
				for _, p := range arr(a["pending"]) {
					task.InputRequests[str(p)] = nil
				}
				task, e = tasks.UpdateInput(task, obj(a["inputResponses"]))
			} else {
				task, e = tasks.Transition(task, str(a["event"]))
			}
			out = append(out, object{"accepted": e == nil, "status": task.Status, "cancelRequested": task.CancelRequested})
		}
		return out
	case "tasks.create":
		caps := decode[*mcp.ClientCapabilities](obj(obj(obj(obj(d["request"])["params"])["_meta"])["io.modelcontextprotocol/clientCapabilities"]))
		result, err := tasks.CreationResult(decode[tasks.Task[any]](d["task"]), caps, d["durable"] == true)
		if err != nil {
			return no(err.Error())
		}
		return result
	case "observability.trace":
		meta := object{}
		observability.Inject(observability.Extract(context.Background(), obj(d["_meta"])), meta)
		if len(meta) == 0 {
			return no("invalid_trace_context")
		}
		return object{"ok": true, "_meta": meta}
	case "observability.redact":
		return observability.Redact(d)
	case "ui.bundle":
		b := obj(d["bundle"])
		if !valid(t, c, "2026-07-28/ui.schema.json#/$defs/UiBundle", b) {
			return no("invalid_ui")
		}
		if obj(obj(obj(b["tool"])["_meta"])["ui"])["resourceUri"] != obj(b["resource"])["uri"] {
			return no("uri_mismatch")
		}
		if _, e := ui.Summary(obj(b["result"])["structuredContent"], int(num(d["summaryBudgetBytes"]))); e != nil {
			return no("summary_budget")
		}
		raw, e := protocol.CanonicalJSON(b["result"])
		if e != nil {
			t.Fatal(e)
		}
		html, e := protocol.CanonicalJSON(obj(b["resource"])["text"])
		if e != nil {
			t.Fatal(e)
		}
		if strings.Contains(string(raw), string(html[1:len(html)-1])) {
			return no("inline_html")
		}
		return ok()
	case "security.authorize", "security.issuer", "security.cimd", "security.lockfile":
		return securityBehavior(t, op, d)
	case "experimental-2027-03-30.gate":
		enabled := d["enabled"] == true
		version := protocol.Version
		if enabled {
			version = v20270330.Version
		}
		return object{"protocolVersion": version, "extensions": v20270330.Negotiate(enabled, decode[[]string](d["requested"]), decode[[]string](d["peerExtensions"]))}
	default:
		return previewBehavior(t, c, op, d)
	}
}

type fixtureProvider struct{ entry skills.Skill }

func (p fixtureProvider) List(context.Context) ([]skills.Skill, error) {
	return []skills.Skill{p.entry}, nil
}
func (fixtureProvider) Read(context.Context, string) ([]byte, error) { return nil, fs.ErrNotExist }

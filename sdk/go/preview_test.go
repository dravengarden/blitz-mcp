package blitz_test

import (
	"github.com/dravengarden/blitz-mcp/sdk/go/experimental/v20270330"
	"github.com/santhosh-tekuri/jsonschema/v6"
	"testing"
)

func previewBehavior(t *testing.T, c *jsonschema.Compiler, op string, d object) any {
	t.Helper()
	switch op {
	case "experimental-2027-03-30.cimd":
		if !valid(t, c, "experimental/2027-03-30/core.schema.json#/$defs/CimdDraft03", d["document"]) {
			return no("invalid_document")
		}
		if err := v20270330.CheckCIMD(str(d["draft"]), str(obj(d["document"])["client_id"]), str(d["requestedId"]), str(d["fetchedId"]), int(num(d["status"])), d["redirected"] == true); err != nil {
			return no(err.Error())
		}
		return ok()
	case "experimental-2027-03-30.files":
		for _, f := range arr(d["files"]) {
			if !valid(t, c, "experimental/2027-03-30/files.schema.json#/$defs/FileInput", f) {
				return no("invalid_file")
			}
		}
		ids, err := v20270330.UploadPlan(decode[[]v20270330.FileInput](d["files"]), num(d["maxSize"]), d["uploadSupported"] == true)
		if err != nil {
			return no(err.Error())
		}
		return object{"ok": true, "uploadIds": ids}
	case "experimental-2027-03-30.interceptors":
		a, b := v20270330.OrderInterceptors(decode[[]v20270330.Interceptor](d["interceptors"]), str(d["event"]), str(d["phase"]))
		return object{"validators": a, "mutators": b}
	case "experimental-2027-03-30.events":
		cc := jsonschema.NewCompiler()
		if e := cc.AddResource("https://example.test/payload", d["payloadSchema"]); e != nil {
			t.Fatal(e)
		}
		schema, e := cc.Compile("https://example.test/payload")
		if e != nil {
			t.Fatal(e)
		}
		a, b := v20270330.FilterEvents(str(d["name"]), decode[[]string](d["seen"]), decode[[]v20270330.Event](d["events"]), func(v any) bool { return schema.Validate(v) == nil })
		return object{"events": a, "seen": b}
	case "experimental-2027-03-30.variants":
		v, e := v20270330.SelectVariant(decode[[]string](d["availableVariants"]), str(d["selected"]))
		if e != nil {
			return no(e.Error())
		}
		return object{"ok": true, "variant": v, "tools": obj(d["catalogs"])[v]}
	case "experimental-2027-03-30.filesystems":
		if e := v20270330.CheckRevision(str(d["method"]), decode[*string](d["currentRevision"]), decode[*string](d["ifMatch"]), decode[*string](d["ifNoneMatch"])); e != nil {
			return no(e.Error())
		}
		return ok()
	default:
		t.Fatalf("unsupported operation %s", op)
		return nil
	}
}

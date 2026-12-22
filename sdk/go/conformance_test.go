package blitz_test

import (
	"bytes"
	"encoding/json"
	"flag"
	"fmt"
	"github.com/dravengarden/blitz-mcp/sdk/go/protocol"
	"github.com/santhosh-tekuri/jsonschema/v6"
	"github.com/yosida95/uritemplate/v3"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
)

const schemaBase = "https://blitz.example/spec/"

type object = map[string]any

func readJSON(t *testing.T, path string) any {
	t.Helper()
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	d := json.NewDecoder(bytes.NewReader(b))
	d.UseNumber()
	var v any
	if err = d.Decode(&v); err != nil {
		t.Fatal(err)
	}
	return v
}
func schemaCatalog(t *testing.T) *jsonschema.Compiler {
	t.Helper()
	c := jsonschema.NewCompiler()
	c.UseLoader(protocol.OfflineLoader{})
	c.AssertFormat()
	c.RegisterFormat(&jsonschema.Format{Name: "uri-template", Validate: func(v any) error {
		if s, ok := v.(string); ok {
			_, err := uritemplate.New(s)
			return err
		}
		return nil
	}})
	err := filepath.WalkDir("../../spec", func(path string, d os.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() || !strings.HasSuffix(path, ".schema.json") {
			return nil
		}
		v := readJSON(t, path)
		id := v.(object)["$id"].(string)
		return c.AddResource(id, v)
	})
	if err != nil {
		t.Fatal(err)
	}
	return c
}
func valid(t *testing.T, c *jsonschema.Compiler, s string, v any) bool {
	t.Helper()
	schema, err := c.Compile(schemaBase + s)
	if err != nil {
		t.Fatal(err)
	}
	return schema.Validate(v) == nil
}
func pointer(v any, p string) any {
	for _, part := range strings.Split(strings.TrimPrefix(p, "/"), "/") {
		part = strings.ReplaceAll(strings.ReplaceAll(part, "~1", "/"), "~0", "~")
		switch x := v.(type) {
		case object:
			v = x[part]
		case []any:
			i, err := strconv.Atoi(part)
			if err != nil {
				panic(err)
			}
			v = x[i]
		default:
			panic("invalid pointer")
		}
	}
	return v
}
func assertJSON(t *testing.T, got, want any) {
	t.Helper()
	a, e := protocol.CanonicalJSON(got)
	if e != nil {
		t.Fatal(e)
	}
	b, e := protocol.CanonicalJSON(want)
	if e != nil {
		t.Fatal(e)
	}
	if !bytes.Equal(a, b) {
		t.Fatalf("got %s; want %s", a, b)
	}
}
func TestConformance(t *testing.T) {
	c := schemaCatalog(t)
	index := readJSON(t, "../../conformance/digests.json").(object)["files"].(object)
	// CodeAct is implemented in TypeScript and Rust only.
	delete(index, "codeact/vectors.json")
	if len(index) != 9 {
		t.Fatalf("expected nine suite digests, got %d", len(index))
	}
	vectors := 0
	defer func() {
		// Only meaningful when no -run filter selected a subset of suites.
		if f := flag.Lookup("test.run"); !t.Failed() && (f == nil || f.Value.String() == "") && vectors != 220 {
			t.Errorf("expected 220 vectors across nine suites, ran %d", vectors)
		}
	}()
	for file, digest := range index {
		t.Run(file, func(t *testing.T) {
			doc := readJSON(t, "../../conformance/"+file).(object)
			rawBytes, err := os.ReadFile("../../conformance/" + file)
			if err != nil {
				t.Fatal(err)
			}
			b, err := protocol.CanonicalJSON(json.RawMessage(rawBytes))
			if err != nil {
				t.Fatal(err)
			}
			if protocol.Digest(b) != digest {
				t.Fatal("digest mismatch")
			}
			for _, raw := range doc["vectors"].([]any) {
				v := raw.(object)
				vectors++
				t.Run(v["id"].(string), func(t *testing.T) {
					if v["operation"] == "schema" {
						assertSchema(t, c, v["schema"].(string), v["input"], v["expected"])
					} else {
						got := behavior(t, c, v["operation"].(string), v["input"].(object))
						assertJSON(t, got, v["expected"])
					}
					if checks, ok := v["checks"].([]any); ok {
						for _, raw := range checks {
							check := raw.(object)
							assertSchema(t, c, check["schema"].(string), pointer(v, check["target"].(string)), check["valid"])
						}
					}
				})
			}
		})
	}
}

// assertSchema checks a structural assertion with the JSON Schema catalog
// and, for security definitions, with the matching runtime validator.
func assertSchema(t *testing.T, c *jsonschema.Compiler, schema string, v, want any) {
	t.Helper()
	assertJSON(t, valid(t, c, schema, v), want)
	if got, checked := securityRuntimeValid(t, schema, v); checked {
		assertJSON(t, got, want)
	}
}
func decode[T any](v any) T {
	var x T
	b, e := json.Marshal(v)
	if e != nil {
		panic(e)
	}
	if e = json.Unmarshal(b, &x); e != nil {
		panic(e)
	}
	return x
}
func str(v any) string { s, _ := v.(string); return s }
func num(v any) int64 {
	n, e := strconv.ParseInt(fmt.Sprint(v), 10, 64)
	if e != nil {
		panic(e)
	}
	return n
}
func arr(v any) []any         { a, _ := v.([]any); return a }
func obj(v any) object        { a, _ := v.(object); return a }
func ok() object              { return object{"ok": true} }
func no(reason string) object { return object{"ok": false, "reason": reason} }

package protocol

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"sort"
	"strconv"
	"strings"
	"unicode/utf8"
)

// CanonicalJSON encodes the restricted blitz-conformance-json-v1 subset.
func CanonicalJSON(v any) ([]byte, error) { return canonical(v, true) }

// CompactJSON sorts keys and uses literal Unicode, while allowing ordinary
// JSON numbers and Unicode keys outside the fixture subset.
func CompactJSON(v any) ([]byte, error) { return canonical(v, false) }
func canonical(v any, strict bool) ([]byte, error) {
	b, err := json.Marshal(v)
	if err != nil {
		return nil, err
	}
	d := json.NewDecoder(bytes.NewReader(b))
	d.UseNumber()
	x, err := readValue(d)
	if err != nil {
		return nil, err
	}
	if _, err = d.Token(); !errors.Is(err, io.EOF) {
		return nil, fmt.Errorf("trailing JSON")
	}
	var out strings.Builder
	if err = writeValue(&out, x, strict); err != nil {
		return nil, err
	}
	return []byte(out.String()), nil
}
func readValue(d *json.Decoder) (any, error) {
	t, err := d.Token()
	if err != nil {
		return nil, err
	}
	switch t {
	case json.Delim('{'):
		out := map[string]any{}
		for d.More() {
			key, err := d.Token()
			if err != nil {
				return nil, err
			}
			k, ok := key.(string)
			if !ok {
				return nil, fmt.Errorf("invalid key")
			}
			if _, ok := out[k]; ok {
				return nil, fmt.Errorf("duplicate key")
			}
			v, err := readValue(d)
			if err != nil {
				return nil, err
			}
			out[k] = v
		}
		_, err = d.Token()
		return out, err
	case json.Delim('['):
		out := []any{}
		for d.More() {
			v, err := readValue(d)
			if err != nil {
				return nil, err
			}
			out = append(out, v)
		}
		_, err = d.Token()
		return out, err
	default:
		return t, nil
	}
}
func writeString(out *strings.Builder, s string) {
	out.WriteByte('"')
	for _, r := range s {
		switch r {
		case '"', '\\':
			out.WriteByte('\\')
			out.WriteRune(r)
		case '\b':
			out.WriteString(`\b`)
		case '\f':
			out.WriteString(`\f`)
		case '\n':
			out.WriteString(`\n`)
		case '\r':
			out.WriteString(`\r`)
		case '\t':
			out.WriteString(`\t`)
		default:
			if r < 32 {
				fmt.Fprintf(out, "\\u%04x", r)
			} else {
				out.WriteRune(r)
			}
		}
	}
	out.WriteByte('"')
}
func writeValue(out *strings.Builder, v any, strict bool) error {
	switch x := v.(type) {
	case nil:
		out.WriteString("null")
	case bool:
		out.WriteString(strconv.FormatBool(x))
	case string:
		if !utf8.ValidString(x) {
			return fmt.Errorf("invalid UTF-8")
		}
		writeString(out, x)
	case json.Number:
		if strict {
			n, err := x.Int64()
			if err != nil || n < -9007199254740991 || n > 9007199254740991 {
				return fmt.Errorf("integer outside canonical subset")
			}
			out.WriteString(strconv.FormatInt(n, 10))
		} else {
			out.WriteString(x.String())
		}
	case []any:
		out.WriteByte('[')
		for i, item := range x {
			if i > 0 {
				out.WriteByte(',')
			}
			if err := writeValue(out, item, strict); err != nil {
				return err
			}
		}
		out.WriteByte(']')
	case map[string]any:
		keys := make([]string, 0, len(x))
		for k := range x {
			if strict {
				for _, r := range k {
					if r > 127 {
						return fmt.Errorf("non-ASCII key")
					}
				}
			}
			keys = append(keys, k)
		}
		sort.Strings(keys)
		out.WriteByte('{')
		for i, k := range keys {
			if i > 0 {
				out.WriteByte(',')
			}
			writeString(out, k)
			out.WriteByte(':')
			if err := writeValue(out, x[k], strict); err != nil {
				return err
			}
		}
		out.WriteByte('}')
	default:
		return fmt.Errorf("unexpected JSON type %T", v)
	}
	return nil
}

// OfflineLoader prevents schema validation from reading files or contacting
// unregistered schema locations.
type OfflineLoader struct{}

func (OfflineLoader) Load(string) (any, error) { return nil, fmt.Errorf("unregistered schema") }

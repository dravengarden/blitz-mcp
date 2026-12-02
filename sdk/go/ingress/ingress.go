// Package ingress implements Blitz MCP strict raw-byte JSON ingress validation,
// RFC 8785 canonical JSON serialization, and SHA-256 operation digests.
package ingress

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"unicode/utf16"
	"unicode/utf8"
)

const (
	MaxBytes = 1 << 20
	MaxDepth = 64
	Int53    = int64((1 << 53) - 1)
)

var (
	intRe = regexp.MustCompile(`^-?(0|[1-9][0-9]*)$`)
	decRe = regexp.MustCompile(`^-?(0|[1-9][0-9]*)(\.[0-9]+)?$`)
)

type RejectError struct {
	Code string
	Path string
}

func (e *RejectError) Error() string {
	p := e.Path
	if p == "" {
		p = "/"
	}
	return fmt.Sprintf("%s at %s", e.Code, p)
}

type numToken struct{ token string }

type seg struct {
	isIdx bool
	idx   int
	key   string
}

func escPtr(s string) string {
	return strings.ReplaceAll(strings.ReplaceAll(s, "~", "~0"), "/", "~1")
}

func unescPtr(s string) string {
	return strings.ReplaceAll(strings.ReplaceAll(s, "~1", "/"), "~0", "~")
}

func renderPath(segs []seg) string {
	var b strings.Builder
	for _, s := range segs {
		b.WriteByte('/')
		if s.isIdx {
			b.WriteString(strconv.Itoa(s.idx))
		} else {
			b.WriteString(escPtr(s.key))
		}
	}
	return b.String()
}

func matchPattern(pattern string, segs []seg) bool {
	if pattern == "" {
		return len(segs) == 0
	}
	want := strings.Split(pattern, "/")[1:]
	if len(want) != len(segs) {
		return false
	}
	for i, w := range want {
		h := segs[i]
		if h.isIdx {
			if w != "*" {
				return false
			}
		} else {
			if w == "*" || unescPtr(w) != h.key {
				return false
			}
		}
	}
	return true
}

func isHex(b byte) bool {
	return (b >= '0' && b <= '9') || (b >= 'a' && b <= 'f') || (b >= 'A' && b <= 'F')
}

type parser struct {
	src string
	i   int
}

func (p *parser) skipWS() {
	for p.i < len(p.src) {
		switch p.src[p.i] {
		case ' ', '\t', '\n', '\r':
			p.i++
		default:
			return
		}
	}
}

func (p *parser) parseHex4() (uint16, error) {
	if p.i+4 > len(p.src) {
		return 0, &RejectError{Code: "malformed_json"}
	}
	for k := 0; k < 4; k++ {
		if !isHex(p.src[p.i+k]) {
			return 0, &RejectError{Code: "malformed_json"}
		}
	}
	v, err := strconv.ParseUint(p.src[p.i:p.i+4], 16, 16)
	if err != nil {
		return 0, &RejectError{Code: "malformed_json"}
	}
	p.i += 4
	return uint16(v), nil
}

func (p *parser) parseString() (string, error) {
	if p.i >= len(p.src) || p.src[p.i] != '"' {
		return "", &RejectError{Code: "malformed_json"}
	}
	p.i++
	var b strings.Builder
	for p.i < len(p.src) {
		c := p.src[p.i]
		if c == '"' {
			p.i++
			return b.String(), nil
		}
		if c < 0x20 {
			return "", &RejectError{Code: "malformed_json"}
		}
		if c == '\\' {
			p.i++
			if p.i >= len(p.src) {
				return "", &RejectError{Code: "malformed_json"}
			}
			esc := p.src[p.i]
			p.i++
			switch esc {
			case '"', '\\', '/':
				b.WriteByte(esc)
			case 'b':
				b.WriteByte('\b')
			case 'f':
				b.WriteByte('\f')
			case 'n':
				b.WriteByte('\n')
			case 'r':
				b.WriteByte('\r')
			case 't':
				b.WriteByte('\t')
			case 'u':
				u1, err := p.parseHex4()
				if err != nil {
					return "", err
				}
				if u1 >= 0xD800 && u1 <= 0xDBFF {
					if p.i+2 > len(p.src) || p.src[p.i] != '\\' || p.src[p.i+1] != 'u' {
						return "", &RejectError{Code: "lone_surrogate"}
					}
					p.i += 2
					u2, err := p.parseHex4()
					if err != nil {
						return "", err
					}
					if u2 < 0xDC00 || u2 > 0xDFFF {
						return "", &RejectError{Code: "lone_surrogate"}
					}
					b.WriteRune(utf16.DecodeRune(rune(u1), rune(u2)))
				} else if u1 >= 0xDC00 && u1 <= 0xDFFF {
					return "", &RejectError{Code: "lone_surrogate"}
				} else {
					b.WriteRune(rune(u1))
				}
			default:
				return "", &RejectError{Code: "malformed_json"}
			}
			continue
		}
		r, size := utf8.DecodeRuneInString(p.src[p.i:])
		if r == utf8.RuneError && size == 1 {
			return "", &RejectError{Code: "invalid_utf8"}
		}
		b.WriteRune(r)
		p.i += size
	}
	return "", &RejectError{Code: "malformed_json"}
}

func (p *parser) parseNumber() (numToken, error) {
	start := p.i
	if p.src[p.i] == '-' {
		p.i++
	}
	if p.i >= len(p.src) {
		return numToken{}, &RejectError{Code: "malformed_json"}
	}
	if p.src[p.i] == '0' {
		p.i++
	} else if p.src[p.i] >= '1' && p.src[p.i] <= '9' {
		for p.i < len(p.src) && p.src[p.i] >= '0' && p.src[p.i] <= '9' {
			p.i++
		}
	} else {
		return numToken{}, &RejectError{Code: "malformed_json"}
	}
	if p.i < len(p.src) && p.src[p.i] == '.' {
		p.i++
		frac := p.i
		for p.i < len(p.src) && p.src[p.i] >= '0' && p.src[p.i] <= '9' {
			p.i++
		}
		if p.i == frac {
			return numToken{}, &RejectError{Code: "malformed_json"}
		}
	}
	if p.i < len(p.src) && (p.src[p.i] == 'e' || p.src[p.i] == 'E') {
		p.i++
		if p.i < len(p.src) && (p.src[p.i] == '+' || p.src[p.i] == '-') {
			p.i++
		}
		exp := p.i
		for p.i < len(p.src) && p.src[p.i] >= '0' && p.src[p.i] <= '9' {
			p.i++
		}
		if p.i == exp {
			return numToken{}, &RejectError{Code: "malformed_json"}
		}
	}
	return numToken{token: p.src[start:p.i]}, nil
}

func (p *parser) parseValue(depth int) (any, error) {
	p.skipWS()
	if depth > MaxDepth {
		return nil, &RejectError{Code: "too_deep"}
	}
	if p.i >= len(p.src) {
		return nil, &RejectError{Code: "malformed_json"}
	}
	switch p.src[p.i] {
	case '{':
		p.i++
		obj := map[string]any{}
		p.skipWS()
		if p.i < len(p.src) && p.src[p.i] == '}' {
			p.i++
			return obj, nil
		}
		for {
			p.skipWS()
			if p.i >= len(p.src) || p.src[p.i] != '"' {
				return nil, &RejectError{Code: "malformed_json"}
			}
			k, err := p.parseString()
			if err != nil {
				return nil, err
			}
			if _, dup := obj[k]; dup {
				return nil, &RejectError{Code: "duplicate_key"}
			}
			p.skipWS()
			if p.i >= len(p.src) || p.src[p.i] != ':' {
				return nil, &RejectError{Code: "malformed_json"}
			}
			p.i++
			v, err := p.parseValue(depth + 1)
			if err != nil {
				return nil, err
			}
			obj[k] = v
			p.skipWS()
			if p.i >= len(p.src) {
				return nil, &RejectError{Code: "malformed_json"}
			}
			sep := p.src[p.i]
			p.i++
			if sep == '}' {
				break
			}
			if sep != ',' {
				return nil, &RejectError{Code: "malformed_json"}
			}
		}
		return obj, nil
	case '[':
		p.i++
		arr := []any{}
		p.skipWS()
		if p.i < len(p.src) && p.src[p.i] == ']' {
			p.i++
			return arr, nil
		}
		for {
			v, err := p.parseValue(depth + 1)
			if err != nil {
				return nil, err
			}
			arr = append(arr, v)
			p.skipWS()
			if p.i >= len(p.src) {
				return nil, &RejectError{Code: "malformed_json"}
			}
			sep := p.src[p.i]
			p.i++
			if sep == ']' {
				break
			}
			if sep != ',' {
				return nil, &RejectError{Code: "malformed_json"}
			}
		}
		return arr, nil
	case '"':
		return p.parseString()
	case '-', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9':
		return p.parseNumber()
	default:
		rest := p.src[p.i:]
		switch {
		case strings.HasPrefix(rest, "true"):
			p.i += 4
			return true, nil
		case strings.HasPrefix(rest, "false"):
			p.i += 5
			return false, nil
		case strings.HasPrefix(rest, "null"):
			p.i += 4
			return nil, nil
		case strings.HasPrefix(rest, "NaN"), strings.HasPrefix(rest, "Infinity"), strings.HasPrefix(rest, "-Infinity"):
			return nil, &RejectError{Code: "non_json_constant"}
		default:
			return nil, &RejectError{Code: "malformed_json"}
		}
	}
}

func applyGrammar(val any, segs []seg, numeric map[string]string) (any, error) {
	grammar := ""
	for pat, g := range numeric {
		if matchPattern(pat, segs) {
			grammar = g
			break
		}
	}
	if grammar != "" {
		switch val.(type) {
		case bool, []any, map[string]any:
			return nil, &RejectError{Code: "invalid_argument", Path: renderPath(segs)}
		}
	}
	switch v := val.(type) {
	case numToken:
		if grammar == "" {
			return nil, &RejectError{Code: "undeclared_number", Path: renderPath(segs)}
		}
		if grammar != "int53" {
			code := "protocol_number_not_digestible"
			if grammar == "decimal_string" || grammar == "id_string" {
				code = "number_for_string_field"
			}
			return nil, &RejectError{Code: code, Path: renderPath(segs)}
		}
		if !intRe.MatchString(v.token) {
			return nil, &RejectError{Code: "not_int53", Path: renderPath(segs)}
		}
		if v.token == "-0" {
			return nil, &RejectError{Code: "negative_zero", Path: renderPath(segs)}
		}
		n, err := strconv.ParseInt(v.token, 10, 64)
		if err != nil || n > Int53 || n < -Int53 {
			return nil, &RejectError{Code: "int53_out_of_range", Path: renderPath(segs)}
		}
		return n, nil
	case string:
		if grammar == "decimal_string" && !decRe.MatchString(v) {
			return nil, &RejectError{Code: "not_decimal_string", Path: renderPath(segs)}
		}
		if grammar == "id_string" && len(v) > 128 {
			return nil, &RejectError{Code: "id_too_long", Path: renderPath(segs)}
		}
		if grammar == "int53" {
			return nil, &RejectError{Code: "string_for_number_field", Path: renderPath(segs)}
		}
		return v, nil
	case []any:
		out := make([]any, len(v))
		for i, item := range v {
			next := append(append([]seg(nil), segs...), seg{isIdx: true, idx: i})
			cv, err := applyGrammar(item, next, numeric)
			if err != nil {
				return nil, err
			}
			out[i] = cv
		}
		return out, nil
	case map[string]any:
		out := make(map[string]any, len(v))
		for k, item := range v {
			next := append(append([]seg(nil), segs...), seg{key: k})
			cv, err := applyGrammar(item, next, numeric)
			if err != nil {
				return nil, err
			}
			out[k] = cv
		}
		return out, nil
	default:
		return val, nil
	}
}

func Ingest(raw []byte, numeric map[string]string) (map[string]any, error) {
	if len(raw) > MaxBytes {
		return nil, &RejectError{Code: "too_large"}
	}
	if !utf8.Valid(raw) {
		return nil, &RejectError{Code: "invalid_utf8"}
	}
	p := &parser{src: string(raw)}
	v, err := p.parseValue(1)
	if err != nil {
		return nil, err
	}
	p.skipWS()
	if p.i != len(p.src) {
		return nil, &RejectError{Code: "malformed_json"}
	}
	obj, ok := v.(map[string]any)
	if !ok {
		return nil, &RejectError{Code: "arguments_not_object"}
	}
	res, err := applyGrammar(obj, []seg{{key: "input"}}, numeric)
	if err != nil {
		return nil, err
	}
	return res.(map[string]any), nil
}

func compareUTF16(a, b string) bool {
	ua := utf16.Encode([]rune(a))
	ub := utf16.Encode([]rune(b))
	n := len(ua)
	if len(ub) < n {
		n = len(ub)
	}
	for i := 0; i < n; i++ {
		if ua[i] != ub[i] {
			return ua[i] < ub[i]
		}
	}
	return len(ua) < len(ub)
}

func quoteJSON(s string) string {
	var b strings.Builder
	b.WriteByte('"')
	for _, r := range s {
		switch r {
		case '"':
			b.WriteString(`\"`)
		case '\\':
			b.WriteString(`\\`)
		case '\b':
			b.WriteString(`\b`)
		case '\f':
			b.WriteString(`\f`)
		case '\n':
			b.WriteString(`\n`)
		case '\r':
			b.WriteString(`\r`)
		case '\t':
			b.WriteString(`\t`)
		default:
			if r < 0x20 {
				fmt.Fprintf(&b, `\u%04x`, r)
			} else {
				b.WriteRune(r)
			}
		}
	}
	b.WriteByte('"')
	return b.String()
}

func JCS(v any) (string, error) {
	switch x := v.(type) {
	case nil:
		return "null", nil
	case bool:
		if x {
			return "true", nil
		}
		return "false", nil
	case int:
		return strconv.Itoa(x), nil
	case int64:
		return strconv.FormatInt(x, 10), nil
	case string:
		return quoteJSON(x), nil
	case []any:
		var b strings.Builder
		b.WriteByte('[')
		for i, item := range x {
			if i > 0 {
				b.WriteByte(',')
			}
			s, err := JCS(item)
			if err != nil {
				return "", err
			}
			b.WriteString(s)
		}
		b.WriteByte(']')
		return b.String(), nil
	case map[string]any:
		keys := make([]string, 0, len(x))
		for k := range x {
			keys = append(keys, k)
		}
		sort.Slice(keys, func(i, j int) bool { return compareUTF16(keys[i], keys[j]) })
		var b strings.Builder
		b.WriteByte('{')
		for i, k := range keys {
			if i > 0 {
				b.WriteByte(',')
			}
			b.WriteString(quoteJSON(k))
			b.WriteByte(':')
			s, err := JCS(x[k])
			if err != nil {
				return "", err
			}
			b.WriteString(s)
		}
		b.WriteByte('}')
		return b.String(), nil
	case json.Number:
		return x.String(), nil
	default:
		return "", fmt.Errorf("unsupported JCS type %T", v)
	}
}

func Digest(operation string, args map[string]any, expected any) (string, error) {
	body := map[string]any{"v": int64(1), "operation": operation, "arguments": args}
	if expected != nil {
		body["expected"] = expected
	}
	canon, err := JCS(body)
	if err != nil {
		return "", err
	}
	sum := sha256.Sum256([]byte(canon))
	return "sha256:" + hex.EncodeToString(sum[:]), nil
}

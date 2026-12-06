package security

import (
	"cmp"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"unicode/utf8"
)

// Severity classifies an audit finding.
type Severity string

// Finding severities.
const (
	// SeverityError fails CI.
	SeverityError Severity = "error"
	// SeverityWarning is advisory.
	SeverityWarning Severity = "warning"
)

// Finding is one static audit result. Messages are short fixed English text
// and never echo descriptions or secrets.
type Finding struct {
	// Code is the stable rule identifier, for example "strict.required".
	Code string `json:"code"`
	// Severity is error or warning.
	Severity Severity `json:"severity"`
	// Path is a JSON Pointer-like location, for example
	// "/tools/lookup/inputSchema/properties/id".
	Path string `json:"path"`
	// Message is a short fixed description of the rule.
	Message string `json:"message"`
}

// ToolAnnotations are MCP tool annotations. Nil hints are unset and take the
// MCP defaults (readOnlyHint=false, destructiveHint=true,
// idempotentHint=false, openWorldHint=true).
type ToolAnnotations struct {
	// Title is the optional display title.
	Title string `json:"title,omitempty"`
	// ReadOnlyHint reports that the tool does not modify its environment.
	ReadOnlyHint *bool `json:"readOnlyHint,omitempty"`
	// DestructiveHint reports that updates may be destructive.
	DestructiveHint *bool `json:"destructiveHint,omitempty"`
	// IdempotentHint reports that repeated calls have no extra effect.
	IdempotentHint *bool `json:"idempotentHint,omitempty"`
	// OpenWorldHint reports interaction with an open set of entities.
	OpenWorldHint *bool `json:"openWorldHint,omitempty"`
}

// Tool is the decoded MCP tool definition audited by this package. Decode
// tools/list results into it to preserve which hints were set explicitly.
type Tool struct {
	// Name is the tool name.
	Name string `json:"name"`
	// Title is the optional display title.
	Title string `json:"title,omitempty"`
	// Description is the model-facing description.
	Description string `json:"description,omitempty"`
	// InputSchema is the decoded JSON Schema of the arguments.
	InputSchema any `json:"inputSchema,omitempty"`
	// OutputSchema is the optional decoded JSON Schema of the result.
	OutputSchema any `json:"outputSchema,omitempty"`
	// Annotations are the optional behavior hints.
	Annotations *ToolAnnotations `json:"annotations,omitempty"`
}

// Behavior is the declared actual behavior of a tool, used to check its
// annotations.
type Behavior struct {
	// Writes reports that the tool creates or updates state.
	Writes bool `json:"writes"`
	// Deletes reports that the tool deletes or overwrites state.
	Deletes bool `json:"deletes"`
	// Idempotent reports that repeated calls have no extra effect.
	Idempotent bool `json:"idempotent"`
	// OpenWorld reports interaction with external entities.
	OpenWorld bool `json:"openWorld"`
}

// SkillMetadata is the decoded skill entry audited by this package.
type SkillMetadata struct {
	// URI is the skill URI.
	URI string `json:"uri"`
	// Frontmatter is the decoded SKILL.md frontmatter.
	Frontmatter map[string]any `json:"frontmatter"`
}

// AuditOptions configures [AuditTools].
type AuditOptions struct {
	// Behaviors maps tool names to their declared behavior.
	Behaviors map[string]Behavior
	// StrictSchemas enables [LintStrictSchema] on input and output schemas.
	StrictSchemas bool
}

// HasErrors reports whether any finding has error severity.
func HasErrors(findings []Finding) bool {
	return slices.ContainsFunc(findings, func(f Finding) bool { return f.Severity == SeverityError })
}

// findings accumulates results and returns them sorted and deduplicated.
type findings []Finding

func (fs *findings) add(code string, severity Severity, path, message string) {
	*fs = append(*fs, Finding{Code: code, Severity: severity, Path: path, Message: message})
}

func sortFindings(fs []Finding) []Finding {
	out := slices.Clone(fs)
	slices.SortFunc(out, func(a, b Finding) int {
		return cmp.Or(strings.Compare(a.Path, b.Path), strings.Compare(a.Code, b.Code), strings.Compare(string(a.Severity), string(b.Severity)), strings.Compare(a.Message, b.Message))
	})
	return slices.Compact(out)
}

// pointerToken escapes a JSON Pointer reference token.
func pointerToken(s string) string {
	return strings.ReplaceAll(strings.ReplaceAll(s, "~", "~0"), "/", "~1")
}

func toolPath(name string) string { return "/tools/" + pointerToken(name) }

// Strict-mode schema limits.
const (
	strictMaxDepth      = 10
	strictMaxProperties = 5000
	strictMaxEnum       = 1000
)

var strictUnsupported = []string{"oneOf", "not", "if", "then", "else", "patternProperties", "unevaluatedProperties", "unevaluatedItems", "propertyNames", "dependentRequired", "dependentSchemas", "contains", "minContains", "maxContains", "minProperties", "maxProperties", "$dynamicRef", "$dynamicAnchor"}

// LintStrictSchema checks a decoded JSON Schema against the portable
// intersection of provider structured-output strict modes. path prefixes
// every finding path. The result is sorted by (path, code).
func LintStrictSchema(schema any, path string) []Finding {
	var out findings
	root, ok := schema.(map[string]any)
	if !ok || root["type"] != "object" {
		out.add("strict.root_type", SeverityError, path, "Root schema must be an object schema with type object.")
	}
	if ok {
		if _, has := root["anyOf"]; has {
			out.add("strict.root_any_of", SeverityError, path, "Root schema must not use anyOf.")
		}
		l := strictLinter{out: &out}
		l.walk(root, path, 0)
		if l.properties > strictMaxProperties {
			out.add("strict.size", SeverityError, path, "Schema declares too many properties.")
		}
	}
	return sortFindings(out)
}

type strictLinter struct {
	out        *findings
	properties int
}

func isObjectSchema(s map[string]any) bool {
	if _, has := s["properties"]; has {
		return true
	}
	switch t := s["type"].(type) {
	case string:
		return t == "object"
	case []any:
		return slices.Contains(t, any("object"))
	}
	return false
}

func (l *strictLinter) walk(node any, path string, depth int) {
	s, ok := node.(map[string]any)
	if !ok {
		l.out.add("strict.boolean_schema", SeverityError, path, "Subschema must be a schema object.")
		return
	}
	for _, k := range strictUnsupported {
		if _, has := s[k]; has {
			l.out.add("strict.unsupported_keyword", SeverityError, path+"/"+pointerToken(k), "Keyword is not supported in strict mode.")
		}
	}
	if ref, has := s["$ref"]; has {
		if r, isString := ref.(string); !isString || !strings.HasPrefix(r, "#/") {
			l.out.add("strict.external_ref", SeverityError, path+"/$ref", "Only local #/ references are supported.")
		}
	}
	if !slices.ContainsFunc([]string{"type", "$ref", "anyOf", "allOf", "enum", "const"}, func(k string) bool { _, has := s[k]; return has }) {
		l.out.add("strict.missing_type", SeverityError, path, "Subschema must declare a type.")
	}
	if e, isArray := s["enum"].([]any); isArray && len(e) > strictMaxEnum {
		l.out.add("strict.enum_size", SeverityError, path+"/enum", "Enum has too many values.")
	}
	if isObjectSchema(s) {
		depth++
		if depth == strictMaxDepth+1 {
			l.out.add("strict.depth", SeverityError, path, "Object nesting is too deep.")
		}
		if s["additionalProperties"] != false {
			l.out.add("strict.additional_properties", SeverityError, path, "Object schema must set additionalProperties to false.")
		}
	}
	required := map[string]bool{}
	if r, isArray := s["required"].([]any); isArray {
		for _, v := range r {
			if name, isString := v.(string); isString {
				required[name] = true
			}
		}
	}
	if props, isMap := s["properties"].(map[string]any); isMap {
		for _, name := range sortedKeys(props) {
			l.properties++
			child := path + "/properties/" + pointerToken(name)
			if !required[name] {
				l.out.add("strict.required", SeverityError, child, "Property must be listed in required.")
			}
			l.walk(props[name], child, depth)
		}
	}
	switch items := s["items"].(type) {
	case nil:
	case []any:
		l.walkList(items, path+"/items", depth)
	default:
		l.walk(items, path+"/items", depth)
	}
	for _, k := range []string{"prefixItems", "anyOf", "allOf"} {
		if list, isArray := s[k].([]any); isArray {
			l.walkList(list, path+"/"+k, depth)
		} else if _, has := s[k]; has {
			l.out.add("strict.boolean_schema", SeverityError, path+"/"+k, "Subschema must be a schema object.")
		}
	}
	for _, k := range []string{"$defs", "definitions"} {
		if defs, isMap := s[k].(map[string]any); isMap {
			for _, name := range sortedKeys(defs) {
				l.walk(defs[name], path+"/"+k+"/"+pointerToken(name), depth)
			}
		}
	}
	if ap, isMap := s["additionalProperties"].(map[string]any); isMap {
		l.walk(ap, path+"/additionalProperties", depth)
	}
}

func (l *strictLinter) walkList(list []any, path string, depth int) {
	for i, item := range list {
		l.walk(item, path+"/"+strconv.Itoa(i), depth)
	}
}

func sortedKeys(m map[string]any) []string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	slices.Sort(keys)
	return keys
}

// CheckToolAnnotations checks annotation consistency, and, when behavior is
// non-nil, agreement with the declared behavior. Findings use the path
// /tools/<name>/annotations and are sorted.
func CheckToolAnnotations(tool Tool, behavior *Behavior) []Finding {
	var out findings
	path := toolPath(tool.Name) + "/annotations"
	a := tool.Annotations
	if a == nil {
		a = &ToolAnnotations{}
	}
	isTrue := func(b *bool) bool { return b != nil && *b }
	isFalse := func(b *bool) bool { return b != nil && !*b }
	readOnly := isTrue(a.ReadOnlyHint)
	switch {
	case readOnly && isTrue(a.DestructiveHint):
		out.add("annotations.read_only_destructive", SeverityError, path, "A read-only tool cannot be destructive.")
	case readOnly && (a.DestructiveHint != nil || a.IdempotentHint != nil):
		out.add("annotations.ignored_hint", SeverityWarning, path, "Destructive and idempotent hints are ignored for read-only tools.")
	}
	if behavior == nil {
		return sortFindings(out)
	}
	b := *behavior
	mutates := b.Writes || b.Deletes
	if mutates && readOnly {
		out.add("annotations.read_only_mismatch", SeverityError, path, "A tool that writes or deletes is marked read-only.")
	}
	if !mutates && !readOnly {
		out.add("annotations.read_only_missing", SeverityWarning, path, "A tool without side effects should set readOnlyHint.")
	}
	if b.Deletes && isFalse(a.DestructiveHint) {
		out.add("annotations.destructive_mismatch", SeverityError, path, "A deleting tool is marked non-destructive.")
	}
	if b.Writes && !b.Deletes && !isFalse(a.DestructiveHint) {
		out.add("annotations.destructive_overstated", SeverityWarning, path, "An additive tool should set destructiveHint to false.")
	}
	if mutates && !b.Idempotent && isTrue(a.IdempotentHint) {
		out.add("annotations.idempotent_mismatch", SeverityError, path, "A non-idempotent tool is marked idempotent.")
	}
	if mutates && b.Idempotent && !isTrue(a.IdempotentHint) {
		out.add("annotations.idempotent_missing", SeverityWarning, path, "An idempotent tool should set idempotentHint.")
	}
	if !b.OpenWorld && !isFalse(a.OpenWorldHint) {
		out.add("annotations.open_world_overstated", SeverityWarning, path, "A closed-world tool should set openWorldHint to false.")
	}
	if b.OpenWorld && isFalse(a.OpenWorldHint) {
		out.add("annotations.open_world_mismatch", SeverityError, path, "An open-world tool is marked closed-world.")
	}
	return sortFindings(out)
}

var (
	toolName  = regexp.MustCompile(`^[A-Za-z0-9_.-]{1,128}$`)
	skillName = regexp.MustCompile(`^[a-z0-9]+(?:-[a-z0-9]+)*$`)
	secrets   = []*regexp.Regexp{
		regexp.MustCompile(`AKIA[0-9A-Z]{16}`),
		regexp.MustCompile(`-----BEGIN [A-Z ]*PRIVATE KEY-----`),
		regexp.MustCompile(`gh[pousr]_[A-Za-z0-9]{36,}`),
		regexp.MustCompile(`xox[abprs]-[A-Za-z0-9-]{10,}`),
		regexp.MustCompile(`sk-[A-Za-z0-9_-]{20,}`),
	}
	injectionMarkers = []string{"ignore previous instructions", "ignore all previous", "disregard previous", "<system>", "</system>", "<important>", "system prompt", "do not tell the user"}
)

const maxDescription = 1024

func hiddenRune(r rune) bool {
	switch {
	case r == '\n' || r == '\t':
		return false
	case r < 0x20, r >= 0x80 && r <= 0x9F:
		return true
	case r >= 0x200B && r <= 0x200F, r >= 0x202A && r <= 0x202E, r >= 0x2060 && r <= 0x2064, r >= 0x2066 && r <= 0x2069, r == 0xFEFF, r >= 0xE0000 && r <= 0xE007F:
		return true
	}
	return false
}

// scanText reports hidden characters, injection markers, and secret-like
// values in s at path.
func scanText(out *findings, path, s string) {
	if strings.ContainsFunc(s, hiddenRune) {
		out.add("metadata.hidden_characters", SeverityError, path, "Text contains hidden or control characters.")
	}
	lower := strings.ToLower(s)
	if slices.ContainsFunc(injectionMarkers, func(m string) bool { return strings.Contains(lower, m) }) {
		out.add("metadata.instruction_injection", SeverityError, path, "Text contains an instruction-injection marker.")
	}
	if slices.ContainsFunc(secrets, func(re *regexp.Regexp) bool { return re.MatchString(s) }) {
		out.add("metadata.secret", SeverityError, path, "Text contains a secret-like value.")
	}
}

// scanSchemaText scans description and title strings throughout a schema.
func scanSchemaText(out *findings, path string, node any) {
	switch v := node.(type) {
	case map[string]any:
		for _, k := range sortedKeys(v) {
			child := path + "/" + pointerToken(k)
			if s, isString := v[k].(string); isString && (k == "description" || k == "title") {
				scanText(out, child, s)
				continue
			}
			scanSchemaText(out, child, v[k])
		}
	case []any:
		for i, item := range v {
			scanSchemaText(out, path+"/"+strconv.Itoa(i), item)
		}
	}
}

// AuditToolMetadata checks tool name, description, hidden characters,
// instruction-injection markers, secret-like values, and input property
// descriptions. Findings use the path /tools/<name> and are sorted.
func AuditToolMetadata(tool Tool) []Finding {
	var out findings
	path := toolPath(tool.Name)
	if !toolName.MatchString(tool.Name) {
		out.add("metadata.tool_name", SeverityError, path, "Tool name must match ^[A-Za-z0-9_.-]{1,128}$.")
	}
	if strings.TrimSpace(tool.Description) == "" {
		out.add("metadata.description_missing", SeverityWarning, path, "Tool description is missing.")
	} else if utf8.RuneCountInString(tool.Description) > maxDescription {
		out.add("metadata.description_length", SeverityWarning, path, "Tool description is longer than 1024 characters.")
	}
	scanText(&out, path, tool.Name)
	scanText(&out, path, tool.Title)
	scanText(&out, path, tool.Description)
	if tool.Annotations != nil {
		scanText(&out, path+"/annotations", tool.Annotations.Title)
	}
	scanSchemaText(&out, path+"/inputSchema", tool.InputSchema)
	scanSchemaText(&out, path+"/outputSchema", tool.OutputSchema)
	if schema, isMap := tool.InputSchema.(map[string]any); isMap {
		if props, isMap := schema["properties"].(map[string]any); isMap {
			for _, name := range sortedKeys(props) {
				prop, _ := props[name].(map[string]any)
				if d, _ := prop["description"].(string); strings.TrimSpace(d) == "" {
					out.add("metadata.property_description", SeverityWarning, path+"/inputSchema/properties/"+pointerToken(name), "Input property description is missing.")
				}
			}
		}
	}
	return sortFindings(out)
}

// AuditSkillMetadata checks skill frontmatter: the name format and length,
// the description, and hidden characters, injection markers, and secrets in
// every frontmatter string. Findings use the path /skills/<name or uri>.
func AuditSkillMetadata(skill SkillMetadata) []Finding {
	var out findings
	name, _ := skill.Frontmatter["name"].(string)
	id := name
	if id == "" {
		id = skill.URI
	}
	path := "/skills/" + pointerToken(id)
	if !skillName.MatchString(name) || len(name) > 64 {
		out.add("metadata.skill_name", SeverityError, path, "Skill name must be lowercase kebab-case of at most 64 characters.")
	}
	description, _ := skill.Frontmatter["description"].(string)
	if strings.TrimSpace(description) == "" {
		out.add("metadata.description_missing", SeverityError, path, "Skill description is missing.")
	} else if utf8.RuneCountInString(description) > maxDescription {
		out.add("metadata.description_length", SeverityError, path, "Skill description is longer than 1024 characters.")
	}
	scanStrings(&out, path, skill.Frontmatter)
	return sortFindings(out)
}

func scanStrings(out *findings, path string, node any) {
	switch v := node.(type) {
	case string:
		scanText(out, path, v)
	case map[string]any:
		for _, k := range sortedKeys(v) {
			scanStrings(out, path, v[k])
		}
	case []any:
		for _, item := range v {
			scanStrings(out, path, item)
		}
	}
}

// AuditTools aggregates [AuditToolMetadata] and [CheckToolAnnotations] (with
// declared behaviors) for every tool, reports duplicate names, and, when
// opts.StrictSchemas is set, runs [LintStrictSchema] on each input schema
// and present output schema. The result is sorted by (path, code).
func AuditTools(tools []Tool, opts AuditOptions) []Finding {
	var out findings
	counts := map[string]int{}
	for _, tool := range tools {
		counts[tool.Name]++
		out = append(out, AuditToolMetadata(tool)...)
		var behavior *Behavior
		if b, has := opts.Behaviors[tool.Name]; has {
			behavior = &b
		}
		out = append(out, CheckToolAnnotations(tool, behavior)...)
		if opts.StrictSchemas {
			out = append(out, LintStrictSchema(tool.InputSchema, toolPath(tool.Name)+"/inputSchema")...)
			if tool.OutputSchema != nil {
				out = append(out, LintStrictSchema(tool.OutputSchema, toolPath(tool.Name)+"/outputSchema")...)
			}
		}
	}
	for name, n := range counts {
		if n > 1 {
			out.add("metadata.duplicate_name", SeverityError, toolPath(name), "Tool name is declared more than once.")
		}
	}
	return sortFindings(out)
}

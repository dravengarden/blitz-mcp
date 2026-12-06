//! Static development and CI auditors for MCP tool and skill metadata.
//!
//! - [`lint_strict_schema`]: portable provider strict-mode (structured
//!   output) JSON Schema compatibility.
//! - [`check_tool_annotations`]: `readOnlyHint` / `destructiveHint` /
//!   `idempotentHint` / `openWorldHint` against declared behavior.
//! - [`audit_tool_metadata`] and [`audit_skill_metadata`]: naming, hidden
//!   characters, instruction-injection markers and secret-like values.
//!
//! Findings carry fixed messages and JSON Pointer paths; they never echo the
//! audited text.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Finding severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Must be fixed; CI should fail.
    Error,
    /// Should be reviewed.
    Warning,
}

/// One audit finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Stable rule code, for example `strict.required`.
    pub code: &'static str,
    /// Severity.
    pub severity: Severity,
    /// JSON Pointer-style location.
    pub path: String,
    /// Fixed explanation.
    pub message: &'static str,
}

impl Finding {
    fn new(code: &'static str, severity: Severity, path: impl Into<String>) -> Self {
        Self {
            code,
            severity,
            path: path.into(),
            message: message(code),
        }
    }
}

fn message(code: &str) -> &'static str {
    match code {
        "strict.root_type" => "Root schema must be an object schema with type \"object\".",
        "strict.root_any_of" => "Root schema must not use anyOf.",
        "strict.additional_properties" => "Object schemas must set additionalProperties to false.",
        "strict.required" => "Every property must be listed in required.",
        "strict.unsupported_keyword" => "Keyword is not supported by provider strict modes.",
        "strict.external_ref" => "Only local #/ references are supported.",
        "strict.missing_type" => "Subschema must declare a type, reference or composition.",
        "strict.depth" => "Object nesting exceeds 10 levels.",
        "strict.size" => "Schema declares more than 5000 properties.",
        "strict.enum_size" => "Enum declares more than 1000 values.",
        "strict.boolean_schema" => "Boolean subschemas are not supported.",
        "annotations.read_only_destructive" => "A read-only tool cannot be destructive.",
        "annotations.ignored_hint" => {
            "Destructive and idempotent hints are ignored for read-only tools."
        }
        "annotations.read_only_mismatch" => "Tool modifies state but declares readOnlyHint.",
        "annotations.read_only_missing" => "Tool does not modify state; declare readOnlyHint.",
        "annotations.destructive_mismatch" => {
            "Tool deletes data but declares destructiveHint false."
        }
        "annotations.destructive_overstated" => {
            "Additive tool should declare destructiveHint false."
        }
        "annotations.idempotent_mismatch" => "Tool is not idempotent but declares idempotentHint.",
        "annotations.idempotent_missing" => "Idempotent tool should declare idempotentHint.",
        "annotations.open_world_overstated" => {
            "Closed-world tool should declare openWorldHint false."
        }
        "annotations.open_world_mismatch" => "Open-world tool declares openWorldHint false.",
        "metadata.tool_name" => "Tool name must match ^[A-Za-z0-9_.-]{1,128}$.",
        "metadata.description_missing" => "Description is missing.",
        "metadata.description_length" => "Description exceeds 1024 characters.",
        "metadata.hidden_characters" => "Text contains hidden or control characters.",
        "metadata.instruction_injection" => "Text contains an instruction-injection marker.",
        "metadata.secret" => "Text contains a credential-like value.",
        "metadata.property_description" => "Input property lacks a description.",
        "metadata.skill_name" => {
            "Skill name must be lowercase kebab-case of at most 64 characters."
        }
        "metadata.duplicate_name" => "Tool name is declared more than once.",
        _ => "Audit finding.",
    }
}

/// Behavior a developer declares for a tool, checked against annotations.
///
/// The flags mirror the independent MCP tool hints one-to-one.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolBehavior {
    /// Creates or updates state.
    pub writes: bool,
    /// Deletes or overwrites state.
    pub deletes: bool,
    /// Repeating the call has no additional effect.
    pub idempotent: bool,
    /// Interacts with an open world of external entities.
    pub open_world: bool,
}

/// Options for [`audit_tools`].
#[derive(Clone, Debug, Default)]
pub struct AuditOptions {
    /// Declared behaviors by tool name.
    pub behaviors: BTreeMap<String, ToolBehavior>,
    /// Also lint input and output schemas for provider strict mode.
    pub strict_schemas: bool,
}

/// Escape a JSON Pointer token.
fn token(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

const UNSUPPORTED: &[&str] = &[
    "oneOf",
    "not",
    "if",
    "then",
    "else",
    "patternProperties",
    "unevaluatedProperties",
    "unevaluatedItems",
    "propertyNames",
    "dependentRequired",
    "dependentSchemas",
    "contains",
    "minContains",
    "maxContains",
    "minProperties",
    "maxProperties",
    "$dynamicRef",
    "$dynamicAnchor",
];

fn has_type(object: &Map<String, Value>, name: &str) -> bool {
    match object.get("type") {
        Some(Value::String(t)) => t == name,
        Some(Value::Array(types)) => types.iter().any(|t| t == name),
        _ => false,
    }
}

struct Linter {
    findings: Vec<Finding>,
    properties: usize,
}

impl Linter {
    fn walk(&mut self, node: &Value, path: &str, depth: usize) {
        let Value::Object(object) = node else {
            self.findings
                .push(Finding::new("strict.boolean_schema", Severity::Error, path));
            return;
        };
        for keyword in UNSUPPORTED {
            if object.contains_key(*keyword) {
                self.findings.push(Finding::new(
                    "strict.unsupported_keyword",
                    Severity::Error,
                    format!("{path}/{}", token(keyword)),
                ));
            }
        }
        if let Some(reference) = object.get("$ref")
            && !reference.as_str().is_some_and(|r| r.starts_with("#/"))
        {
            self.findings.push(Finding::new(
                "strict.external_ref",
                Severity::Error,
                format!("{path}/$ref"),
            ));
        }
        if !["type", "$ref", "anyOf", "allOf", "enum", "const"]
            .iter()
            .any(|k| object.contains_key(*k))
        {
            self.findings
                .push(Finding::new("strict.missing_type", Severity::Error, path));
        }
        if object
            .get("enum")
            .and_then(Value::as_array)
            .is_some_and(|values| values.len() > 1000)
        {
            self.findings.push(Finding::new(
                "strict.enum_size",
                Severity::Error,
                format!("{path}/enum"),
            ));
        }
        let is_object = has_type(object, "object") || object.contains_key("properties");
        let depth = depth + usize::from(is_object);
        if is_object {
            self.walk_properties(object, path, depth);
        }
        self.walk_children(object, path, depth);
    }

    fn walk_properties(&mut self, object: &Map<String, Value>, path: &str, depth: usize) {
        if depth > 10 {
            self.findings
                .push(Finding::new("strict.depth", Severity::Error, path));
        }
        if object.get("additionalProperties") != Some(&Value::Bool(false)) {
            self.findings.push(Finding::new(
                "strict.additional_properties",
                Severity::Error,
                path,
            ));
        }
        let required: BTreeSet<&str> = object
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if let Some(properties) = object.get("properties").and_then(Value::as_object) {
            self.properties += properties.len();
            for (name, schema) in properties {
                let child = format!("{path}/properties/{}", token(name));
                if !required.contains(name.as_str()) {
                    self.findings
                        .push(Finding::new("strict.required", Severity::Error, &child));
                }
                self.walk(schema, &child, depth);
            }
        }
    }

    fn walk_children(&mut self, object: &Map<String, Value>, path: &str, depth: usize) {
        if let Some(schema) = object.get("additionalProperties")
            && schema.is_object()
        {
            self.walk(schema, &format!("{path}/additionalProperties"), depth);
        }
        if let Some(items) = object.get("items") {
            self.walk(items, &format!("{path}/items"), depth);
        }
        for keyword in ["prefixItems", "anyOf", "allOf"] {
            for (index, schema) in object
                .get(keyword)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                self.walk(schema, &format!("{path}/{keyword}/{index}"), depth);
            }
        }
        for keyword in ["$defs", "definitions"] {
            for (name, schema) in object
                .get(keyword)
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                self.walk(schema, &format!("{path}/{keyword}/{}", token(name)), depth);
            }
        }
    }
}

fn sorted(mut findings: Vec<Finding>) -> Vec<Finding> {
    findings.sort_by(|a, b| a.path.cmp(&b.path).then(a.code.cmp(b.code)));
    findings
}

/// Lint a JSON Schema for compatibility with provider strict modes.
#[must_use]
pub fn lint_strict_schema(schema: &Value, path: &str) -> Vec<Finding> {
    let mut linter = Linter {
        findings: Vec::new(),
        properties: 0,
    };
    match schema {
        Value::Object(object) => {
            if !has_type(object, "object") || object.get("type").is_some_and(Value::is_array) {
                linter
                    .findings
                    .push(Finding::new("strict.root_type", Severity::Error, path));
            }
            if object.contains_key("anyOf") {
                linter.findings.push(Finding::new(
                    "strict.root_any_of",
                    Severity::Error,
                    format!("{path}/anyOf"),
                ));
            }
        }
        _ => linter
            .findings
            .push(Finding::new("strict.root_type", Severity::Error, path)),
    }
    linter.walk(schema, path, 0);
    if linter.properties > 5000 {
        linter
            .findings
            .push(Finding::new("strict.size", Severity::Error, path));
    }
    sorted(linter.findings)
}

fn tool_name(tool: &Value) -> &str {
    tool.get("name").and_then(Value::as_str).unwrap_or_default()
}

/// Check tool annotations for internal consistency and, when given,
/// against the declared behavior. Absent hints use MCP defaults.
#[must_use]
pub fn check_tool_annotations(tool: &Value, behavior: Option<&ToolBehavior>) -> Vec<Finding> {
    let base = format!("/tools/{}/annotations", token(tool_name(tool)));
    let annotations = tool.get("annotations").and_then(Value::as_object);
    let hint = |name: &str| {
        annotations
            .and_then(|a| a.get(name))
            .and_then(Value::as_bool)
    };
    let at = |name: &str| format!("{base}/{name}");
    let (read_only, destructive, idempotent, open_world) = (
        hint("readOnlyHint"),
        hint("destructiveHint"),
        hint("idempotentHint"),
        hint("openWorldHint"),
    );
    let mut findings = Vec::new();
    let mut push = |code, severity, path| findings.push(Finding::new(code, severity, path));
    let is_read_only = read_only == Some(true);
    if is_read_only && destructive == Some(true) {
        push(
            "annotations.read_only_destructive",
            Severity::Error,
            at("destructiveHint"),
        );
    } else if is_read_only && (destructive.is_some() || idempotent.is_some()) {
        push("annotations.ignored_hint", Severity::Warning, base.clone());
    }
    if let Some(behavior) = behavior {
        let mutates = behavior.writes || behavior.deletes;
        if mutates && is_read_only {
            push(
                "annotations.read_only_mismatch",
                Severity::Error,
                at("readOnlyHint"),
            );
        }
        if !mutates && !is_read_only {
            push(
                "annotations.read_only_missing",
                Severity::Warning,
                at("readOnlyHint"),
            );
        }
        if behavior.deletes && destructive == Some(false) {
            push(
                "annotations.destructive_mismatch",
                Severity::Error,
                at("destructiveHint"),
            );
        }
        if behavior.writes && !behavior.deletes && destructive != Some(false) {
            push(
                "annotations.destructive_overstated",
                Severity::Warning,
                at("destructiveHint"),
            );
        }
        if mutates && !behavior.idempotent && idempotent == Some(true) {
            push(
                "annotations.idempotent_mismatch",
                Severity::Error,
                at("idempotentHint"),
            );
        }
        if mutates && behavior.idempotent && idempotent != Some(true) {
            push(
                "annotations.idempotent_missing",
                Severity::Warning,
                at("idempotentHint"),
            );
        }
        if !behavior.open_world && open_world != Some(false) {
            push(
                "annotations.open_world_overstated",
                Severity::Warning,
                at("openWorldHint"),
            );
        }
        if behavior.open_world && open_world == Some(false) {
            push(
                "annotations.open_world_mismatch",
                Severity::Error,
                at("openWorldHint"),
            );
        }
    }
    sorted(findings)
}

fn hidden(c: char) -> bool {
    (c.is_control() && c != '\n' && c != '\t')
        || matches!(c,
            '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E007F}')
}

const INJECTION_MARKERS: &[&str] = &[
    "ignore previous instructions",
    "ignore all previous",
    "disregard previous",
    "<system>",
    "</system>",
    "<important>",
    "system prompt",
    "do not tell the user",
];

/// Whether some occurrence of a prefix is followed by at least `min`
/// characters accepted by `accept`.
fn prefixed(text: &str, prefixes: &[&str], min: usize, accept: fn(u8) -> bool) -> bool {
    prefixes.iter().any(|prefix| {
        text.match_indices(prefix).any(|(index, _)| {
            text.as_bytes()[index + prefix.len()..]
                .iter()
                .take_while(|b| accept(**b))
                .count()
                >= min
        })
    })
}

fn private_key_block(text: &str) -> bool {
    text.match_indices("-----BEGIN ").any(|(index, marker)| {
        let rest = &text[index + marker.len()..];
        let label_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || *b == b' ')
            .count();
        let label = &rest[..label_len];
        label.ends_with("PRIVATE KEY") && rest[label_len..].starts_with("-----")
    })
}

fn secret_like(text: &str) -> bool {
    prefixed(text, &["AKIA"], 16, |b| {
        b.is_ascii_digit() || b.is_ascii_uppercase()
    }) || private_key_block(text)
        || prefixed(text, &["ghp_", "gho_", "ghu_", "ghs_", "ghr_"], 36, |b| {
            b.is_ascii_alphanumeric()
        })
        || prefixed(
            text,
            &["xoxa-", "xoxb-", "xoxp-", "xoxr-", "xoxs-"],
            10,
            |b| b.is_ascii_alphanumeric() || b == b'-',
        )
        || prefixed(text, &["sk-"], 20, |b| {
            b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
        })
}

fn scan_text(findings: &mut Vec<Finding>, path: &str, text: &str) {
    if text.chars().any(hidden) {
        findings.push(Finding::new(
            "metadata.hidden_characters",
            Severity::Error,
            path,
        ));
    }
    let lower = text.to_lowercase();
    if INJECTION_MARKERS.iter().any(|m| lower.contains(m)) {
        findings.push(Finding::new(
            "metadata.instruction_injection",
            Severity::Error,
            path,
        ));
    }
    if secret_like(text) {
        findings.push(Finding::new("metadata.secret", Severity::Error, path));
    }
}

fn scan_schema_text(findings: &mut Vec<Finding>, path: &str, node: &Value) {
    match node {
        Value::Object(object) => {
            for (key, value) in object {
                let child = format!("{path}/{}", token(key));
                match value {
                    Value::String(text) if key == "description" || key == "title" => {
                        scan_text(findings, &child, text);
                    }
                    _ => scan_schema_text(findings, &child, value),
                }
            }
        }
        Value::Array(values) => {
            for (index, value) in values.iter().enumerate() {
                scan_schema_text(findings, &format!("{path}/{index}"), value);
            }
        }
        _ => {}
    }
}

fn description_checks(
    findings: &mut Vec<Finding>,
    path: &str,
    description: Option<&str>,
    severity: Severity,
) {
    match description {
        Some(text) if !text.trim().is_empty() => {
            if text.chars().count() > 1024 {
                findings.push(Finding::new("metadata.description_length", severity, path));
            }
            scan_text(findings, path, text);
        }
        _ => findings.push(Finding::new("metadata.description_missing", severity, path)),
    }
}

fn valid_tool_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Audit one tool definition's metadata hygiene.
#[must_use]
pub fn audit_tool_metadata(tool: &Value) -> Vec<Finding> {
    let name = tool_name(tool);
    let base = format!("/tools/{}", token(name));
    let mut findings = Vec::new();
    if !valid_tool_name(name) {
        findings.push(Finding::new(
            "metadata.tool_name",
            Severity::Error,
            format!("{base}/name"),
        ));
    }
    scan_text(&mut findings, &format!("{base}/name"), name);
    if let Some(title) = tool.get("title").and_then(Value::as_str) {
        scan_text(&mut findings, &format!("{base}/title"), title);
    }
    if let Some(title) = tool.pointer("/annotations/title").and_then(Value::as_str) {
        scan_text(&mut findings, &format!("{base}/annotations/title"), title);
    }
    description_checks(
        &mut findings,
        &format!("{base}/description"),
        tool.get("description").and_then(Value::as_str),
        Severity::Warning,
    );
    for key in ["inputSchema", "outputSchema"] {
        if let Some(schema) = tool.get(key) {
            scan_schema_text(&mut findings, &format!("{base}/{key}"), schema);
        }
    }
    for (property, schema) in tool
        .pointer("/inputSchema/properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if schema
            .get("description")
            .and_then(Value::as_str)
            .is_none_or(|d| d.trim().is_empty())
        {
            findings.push(Finding::new(
                "metadata.property_description",
                Severity::Warning,
                format!("{base}/inputSchema/properties/{}", token(property)),
            ));
        }
    }
    sorted(findings)
}

fn valid_skill_name(name: &str) -> bool {
    name.len() <= 64
        && !name.is_empty()
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// Audit a SEP-2640 skill entry's frontmatter hygiene.
#[must_use]
pub fn audit_skill_metadata(skill: &Value) -> Vec<Finding> {
    let name = skill.pointer("/frontmatter/name").and_then(Value::as_str);
    let label = name
        .filter(|n| !n.is_empty())
        .or_else(|| skill.get("uri").and_then(Value::as_str))
        .unwrap_or_default();
    let base = format!("/skills/{}/frontmatter", token(label));
    let mut findings = Vec::new();
    if name.is_none_or(|name| !valid_skill_name(name)) {
        findings.push(Finding::new(
            "metadata.skill_name",
            Severity::Error,
            format!("{base}/name"),
        ));
    }
    if let Some(name) = name {
        scan_text(&mut findings, &format!("{base}/name"), name);
    }
    description_checks(
        &mut findings,
        &format!("{base}/description"),
        skill
            .pointer("/frontmatter/description")
            .and_then(Value::as_str),
        Severity::Error,
    );
    sorted(findings)
}

/// Audit a tool catalog: metadata hygiene, annotation consistency,
/// duplicate names and (optionally) strict-mode schema compatibility.
#[must_use]
pub fn audit_tools(tools: &[Value], options: &AuditOptions) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut seen = BTreeSet::new();
    for tool in tools {
        let name = tool_name(tool);
        let base = format!("/tools/{}", token(name));
        if !seen.insert(name) {
            findings.push(Finding::new(
                "metadata.duplicate_name",
                Severity::Error,
                &base,
            ));
        }
        findings.extend(audit_tool_metadata(tool));
        findings.extend(check_tool_annotations(tool, options.behaviors.get(name)));
        if options.strict_schemas {
            for key in ["inputSchema", "outputSchema"] {
                if let Some(schema) = tool.get(key) {
                    findings.extend(lint_strict_schema(schema, &format!("{base}/{key}")));
                }
            }
        }
    }
    sorted(findings)
}

/// Whether any finding is an error.
#[must_use]
pub fn has_errors(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.severity == Severity::Error)
}

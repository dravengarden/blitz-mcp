//! Blitz operation manifest: validation, revision, and generation of the
//! program-facing TypeScript declarations and help topics.
//!
//! The manifest format is specified by `spec/manifest.schema.json`; this crate
//! enforces the rules a JSON Schema cannot express (numeric-grammar
//! completeness, integer-only numbers for canonical hashing, the supported
//! schema subset) and is the single reference generator for every host.

#![forbid(unsafe_code)]

pub mod instance;
mod jcs;
mod ts;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::Value;
use sha2::{Digest, Sha256};

pub use jcs::canonical;

/// One validation problem, located by a JSON Pointer into the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub code: &'static str,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {}",
            if self.path.is_empty() {
                "/"
            } else {
                &self.path
            },
            self.code
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Read,
    Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grammar {
    Int53,
    DecimalString,
    IdString,
    ProtocolNumber,
}

impl Grammar {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "int53" => Self::Int53,
            "decimal_string" => Self::DecimalString,
            "id_string" => Self::IdString,
            "protocol_number" => Self::ProtocolNumber,
            _ => return None,
        })
    }
}

/// Contract metadata for an `action` operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionSpec {
    /// `none` or `idempotent_by_scoped_id`.
    pub guarantee: String,
    /// Optional JSON Pointer into `/input` carrying the caller-supplied scoped ID.
    pub id_field: Option<String>,
    /// Optional receipt domain (e.g. `calls`, `review`, `preferences`, `memory`).
    pub domain: Option<String>,
    /// Whether this action may be invoked inside a composed staged write program
    /// (`execute({ program, operation })`).
    pub staged: bool,
    /// Whether this action requires explicit confirmation / policy approval.
    pub requires_confirmation: bool,
    /// Whether this action may settle asynchronously / run long.
    pub long_running: bool,
    /// Whether this action triggers effects outside the local store.
    pub external_effects: bool,
}

/// Optional direct MCP tool exposure for an operation (zero-code shortcut).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectTool {
    pub name: String,
    pub description: Option<String>,
    pub destructive: bool,
    pub idempotent: bool,
}

#[derive(Debug, Clone)]
pub struct Operation {
    pub name: String,
    pub kind: Kind,
    pub summary: String,
    pub input: Value,
    pub output: Value,
    pub numeric: BTreeMap<String, Grammar>,
    /// `none` or `idempotent_by_scoped_id` for actions.
    pub guarantee: Option<String>,
    /// Full action contract metadata when `kind == Kind::Action`.
    pub action: Option<ActionSpec>,
    /// Optional direct MCP tool shortcut metadata.
    pub direct_tool: Option<DirectTool>,
    pub budgets: Budgets,
}

impl Operation {
    /// Whether this operation is an action callable inside a staged write program.
    pub fn is_staged_action(&self) -> bool {
        self.kind == Kind::Action && self.action.as_ref().is_some_and(|a| a.staged)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Budgets {
    pub max_rows: u64,
    pub max_bytes: u64,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone)]
pub struct Manifest {
    pub server: String,
    pub server_revision: String,
    /// `sha256:<hex>` of the RFC 8785 serialization of the whole manifest.
    pub revision: String,
    pub operations: Vec<Operation>,
}

const SCHEMA_KEYWORDS: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "const",
    "oneOf",
    "anyOf",
    "description",
    "title",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "minLength",
    "maxLength",
    "format",
    "minItems",
    "maxItems",
    "uniqueItems",
    "default",
    "examples",
];

/// Identifiers that cannot be used as TypeScript namespace or function names.
const RESERVED: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "let",
    "static",
    "yield",
    "await",
    "implements",
    "interface",
    "package",
    "private",
    "protected",
    "public",
];

struct Checker {
    problems: Vec<Problem>,
}

impl Checker {
    fn add(&mut self, path: impl Into<String>, code: &'static str) {
        self.problems.push(Problem {
            path: path.into(),
            code,
        });
    }
}

/// Parse and validate a manifest. All problems are reported, not just the first.
pub fn parse(bytes: &[u8]) -> Result<Manifest, Vec<Problem>> {
    let raw: Value = serde_json::from_slice(bytes).map_err(|_| {
        vec![Problem {
            path: String::new(),
            code: "malformed_json",
        }]
    })?;
    let mut c = Checker {
        problems: Vec::new(),
    };
    check_numbers_are_integers(&raw, "", &mut c);

    let obj = match raw.as_object() {
        Some(o) => o,
        None => {
            c.add("", "not_object");
            return Err(c.problems);
        }
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "manifest_version" | "server" | "operations") {
            c.add(format!("/{}", esc(key)), "unknown_field");
        }
    }
    if obj.get("manifest_version") != Some(&Value::String("1".into())) {
        c.add("/manifest_version", "unsupported_version");
    }
    let server = obj.get("server").and_then(Value::as_object);
    let server_name = server
        .and_then(|s| s.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !valid_server_name(server_name) {
        c.add("/server/name", "invalid_name");
    }
    let server_revision = server
        .and_then(|s| s.get("revision"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if server_revision.is_empty() || server_revision.len() > 64 {
        c.add("/server/revision", "invalid_revision");
    }

    let mut operations = Vec::new();
    let mut names = BTreeSet::new();
    let mut direct_names = BTreeSet::new();
    match obj.get("operations").and_then(Value::as_array) {
        Some(ops) => {
            if ops.len() > 1024 {
                c.add("/operations", "too_many_operations");
            }
            for (i, op) in ops.iter().enumerate() {
                let base = format!("/operations/{i}");
                if let Some(parsed) = operation(op, &base, &mut c) {
                    if !names.insert(parsed.name.clone()) {
                        c.add(format!("{base}/name"), "duplicate_name");
                    }
                    if let Some(dt) = &parsed.direct_tool
                        && !direct_names.insert(dt.name.clone())
                    {
                        c.add(format!("{base}/direct_tool/name"), "duplicate_direct_tool");
                    }
                    operations.push(parsed);
                }
            }
            check_namespace_collisions(&operations, &mut c);
        }
        None => c.add("/operations", "missing"),
    }

    if !c.problems.is_empty() {
        return Err(c.problems);
    }
    Ok(Manifest {
        server: server_name.to_owned(),
        server_revision: server_revision.to_owned(),
        revision: format!(
            "sha256:{}",
            hex(&Sha256::digest(canonical(&raw).as_bytes()))
        ),
        operations,
    })
}

fn operation(op: &Value, base: &str, c: &mut Checker) -> Option<Operation> {
    let Some(o) = op.as_object() else {
        c.add(base, "not_object");
        return None;
    };
    for key in o.keys() {
        if !matches!(
            key.as_str(),
            "name"
                | "kind"
                | "summary"
                | "input"
                | "output"
                | "numeric"
                | "scope"
                | "budgets"
                | "action"
                | "direct_tool"
        ) {
            c.add(format!("{base}/{}", esc(key)), "unknown_field");
        }
    }
    let name = o.get("name").and_then(Value::as_str).unwrap_or("");
    if !valid_operation_name(name) {
        c.add(format!("{base}/name"), "invalid_name");
    }
    let kind = match o.get("kind").and_then(Value::as_str) {
        Some("read") => Kind::Read,
        Some("action") => Kind::Action,
        _ => {
            c.add(format!("{base}/kind"), "invalid_kind");
            Kind::Read
        }
    };
    let summary = o.get("summary").and_then(Value::as_str).unwrap_or("");
    if summary.is_empty() || summary.chars().count() > 200 {
        c.add(format!("{base}/summary"), "invalid_summary");
    }
    let empty = Value::Object(Default::default());
    let input = o.get("input").unwrap_or(&empty);
    let output = o.get("output").unwrap_or(&empty);
    if o.get("input").is_none() {
        c.add(format!("{base}/input"), "missing");
    }
    if o.get("output").is_none() {
        c.add(format!("{base}/output"), "missing");
    }
    if input.get("type").and_then(Value::as_str) != Some("object") {
        c.add(format!("{base}/input/type"), "input_not_object");
    }

    // Numeric grammar map.
    let mut numeric = BTreeMap::new();
    match o.get("numeric").and_then(Value::as_object) {
        Some(map) => {
            for (pointer, grammar) in map {
                let at = format!("{base}/numeric/{}", esc(pointer));
                match grammar.as_str().and_then(Grammar::parse) {
                    // Protocol-defined numbers are not part of v1 operation
                    // manifests; their grammar lives in the MCP spec.
                    Some(Grammar::ProtocolNumber) => c.add(at, "unsupported_in_v1"),
                    Some(g) => {
                        numeric.insert(pointer.clone(), g);
                    }
                    None => c.add(at, "invalid_grammar"),
                }
            }
        }
        None => c.add(format!("{base}/numeric"), "missing"),
    }
    let mut seen = BTreeMap::new();
    schema(
        input,
        "/input",
        &format!("{base}/input"),
        &numeric,
        &mut seen,
        c,
    );
    schema(
        output,
        "/output",
        &format!("{base}/output"),
        &numeric,
        &mut seen,
        c,
    );
    for pointer in numeric.keys() {
        if !seen.contains_key(pointer) {
            c.add(
                format!("{base}/numeric/{}", esc(pointer)),
                "numeric_unknown_pointer",
            );
        }
    }
    for pointer in literal_stars(input, output, &numeric) {
        c.add(
            format!("{base}/numeric/{}", esc(&pointer)),
            "ambiguous_literal_star",
        );
    }

    // Scope and budgets.
    match o.get("scope").and_then(Value::as_object) {
        Some(s) => {
            let resource = s.get("resource").and_then(Value::as_str).unwrap_or("");
            if resource.is_empty() || resource.len() > 64 {
                c.add(format!("{base}/scope/resource"), "invalid_resource");
            }
        }
        None => c.add(format!("{base}/scope"), "missing"),
    }
    let mut budgets = Budgets::default();
    match o.get("budgets").and_then(Value::as_object) {
        Some(b) => {
            budgets = Budgets {
                max_rows: b.get("max_rows").and_then(Value::as_u64).unwrap_or(0),
                max_bytes: b.get("max_bytes").and_then(Value::as_u64).unwrap_or(0),
                timeout_ms: b.get("timeout_ms").and_then(Value::as_u64).unwrap_or(0),
            };
            for (key, max) in [
                ("max_rows", 100_000),
                ("max_bytes", 16_777_216),
                ("timeout_ms", 60_000),
            ] {
                match b.get(key).and_then(Value::as_u64) {
                    Some(v) if (1..=max).contains(&v) => {}
                    _ => c.add(format!("{base}/budgets/{key}"), "out_of_range"),
                }
            }
        }
        None => c.add(format!("{base}/budgets"), "missing"),
    }

    // Action contract.
    let action_spec = match (kind, o.get("action")) {
        (Kind::Read, Some(_)) => {
            c.add(format!("{base}/action"), "action_on_read");
            None
        }
        (Kind::Action, None) => {
            c.add(format!("{base}/action"), "missing");
            None
        }
        (Kind::Read, None) => None,
        (Kind::Action, Some(a)) => action(a, &format!("{base}/action"), &seen, c),
    };
    let guarantee = action_spec.as_ref().map(|a| a.guarantee.clone());

    let direct_tool = o.get("direct_tool").and_then(|dt| {
        parse_direct_tool(
            dt,
            &format!("{base}/direct_tool"),
            kind,
            guarantee.as_deref(),
            c,
        )
    });

    Some(Operation {
        name: name.to_owned(),
        kind,
        summary: summary.to_owned(),
        input: input.clone(),
        output: output.clone(),
        numeric,
        guarantee,
        action: action_spec,
        direct_tool,
        budgets,
    })
}

fn valid_tool_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || matches!(*x, b'_' | b'-'))
}

fn valid_domain_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter().all(|x| {
            x.is_ascii_lowercase() || x.is_ascii_digit() || matches!(*x, b'_' | b'.' | b'-')
        })
}

fn parse_direct_tool(
    v: &Value,
    base: &str,
    kind: Kind,
    guarantee: Option<&str>,
    c: &mut Checker,
) -> Option<DirectTool> {
    let Some(o) = v.as_object() else {
        c.add(base, "not_object");
        return None;
    };
    for key in o.keys() {
        if !matches!(
            key.as_str(),
            "name" | "description" | "destructive" | "idempotent"
        ) {
            c.add(format!("{base}/{}", esc(key)), "unknown_field");
        }
    }
    let name = o.get("name").and_then(Value::as_str).unwrap_or("");
    if !valid_tool_name(name) {
        c.add(format!("{base}/name"), "invalid_name");
    }
    let description = match o.get("description") {
        None => None,
        Some(Value::String(s)) if !s.is_empty() && s.chars().count() <= 512 => Some(s.clone()),
        Some(_) => {
            c.add(format!("{base}/description"), "invalid_description");
            None
        }
    };
    let destructive = match o.get("destructive") {
        None => kind == Kind::Action,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            c.add(format!("{base}/destructive"), "invalid_type");
            kind == Kind::Action
        }
    };
    let default_idem = kind == Kind::Read || guarantee == Some("idempotent_by_scoped_id");
    let idempotent = match o.get("idempotent") {
        None => default_idem,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            c.add(format!("{base}/idempotent"), "invalid_type");
            default_idem
        }
    };
    Some(DirectTool {
        name: name.to_owned(),
        description,
        destructive,
        idempotent,
    })
}

fn action(
    a: &Value,
    base: &str,
    seen: &BTreeMap<String, &'static str>,
    c: &mut Checker,
) -> Option<ActionSpec> {
    let Some(o) = a.as_object() else {
        c.add(base, "not_object");
        return None;
    };
    let bool_flag = |flag: &str, c: &mut Checker| -> bool {
        match o.get(flag) {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                c.add(format!("{base}/{flag}"), "invalid_type");
                false
            }
        }
    };
    let requires_confirmation = bool_flag("requires_confirmation", c);
    let long_running = bool_flag("long_running", c);
    let external_effects = bool_flag("external_effects", c);
    let staged = bool_flag("staged", c);
    if staged && requires_confirmation {
        c.add(
            format!("{base}/requires_confirmation"),
            "staged_requires_confirmation_unsupported",
        );
    }
    let domain = match o.get("domain") {
        None => None,
        Some(Value::String(d)) if valid_domain_name(d) => Some(d.clone()),
        Some(_) => {
            c.add(format!("{base}/domain"), "invalid_domain");
            None
        }
    };
    for key in o.keys() {
        if !matches!(
            key.as_str(),
            "guarantee"
                | "id_field"
                | "domain"
                | "staged"
                | "requires_confirmation"
                | "long_running"
                | "external_effects"
        ) {
            c.add(format!("{base}/{}", esc(key)), "unknown_field");
        }
    }
    let guarantee = o.get("guarantee").and_then(Value::as_str).unwrap_or("");
    let mut id_field = None;
    match guarantee {
        "none" => {
            if let Some(f) = o.get("id_field") {
                match f.as_str() {
                    Some(field) if seen.get(field) == Some(&"string") => {
                        id_field = Some(field.to_owned());
                    }
                    _ => c.add(format!("{base}/id_field"), "id_field_not_string_input"),
                }
            }
        }
        "idempotent_by_scoped_id" => match o.get("id_field").and_then(Value::as_str) {
            Some(field) if seen.get(field) == Some(&"string") => {
                id_field = Some(field.to_owned());
            }
            Some(_) => c.add(format!("{base}/id_field"), "id_field_not_string_input"),
            None => c.add(format!("{base}/id_field"), "missing"),
        },
        _ => c.add(format!("{base}/guarantee"), "invalid_guarantee"),
    }
    Some(ActionSpec {
        guarantee: guarantee.to_owned(),
        id_field,
        domain,
        staged,
        requires_confirmation,
        long_running,
        external_effects,
    })
}

/// Walk a schema, check the supported subset, and record the primitive kind
/// found at every data pointer (`/input/a/*/b`).
fn schema(
    s: &Value,
    pointer: &str,
    at: &str,
    numeric: &BTreeMap<String, Grammar>,
    seen: &mut BTreeMap<String, &'static str>,
    c: &mut Checker,
) {
    let Some(o) = s.as_object() else {
        if !matches!(s, Value::Bool(_)) {
            c.add(at, "schema_not_object");
        }
        return;
    };
    for key in o.keys() {
        if !SCHEMA_KEYWORDS.contains(&key.as_str()) {
            c.add(format!("{at}/{}", esc(key)), "unsupported_schema_keyword");
        }
    }
    let types: Vec<&str> = match o.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let numberish = types.iter().any(|t| matches!(*t, "integer" | "number"));
    if types.contains(&"number") {
        c.add(format!("{at}/type"), "non_integer_number_type");
    }
    if numberish {
        seen.insert(pointer.to_owned(), "number");
        match numeric.get(pointer) {
            None => c.add(at, "numeric_grammar_missing"),
            Some(Grammar::Int53 | Grammar::ProtocolNumber) => {}
            Some(_) => c.add(at, "numeric_grammar_mismatch"),
        }
    } else if types.contains(&"string") {
        seen.insert(pointer.to_owned(), "string");
        if numeric.get(pointer) == Some(&Grammar::Int53) {
            c.add(at, "numeric_grammar_mismatch");
        }
    }
    if let Some(props) = o.get("properties").and_then(Value::as_object) {
        for (name, sub) in props {
            schema(
                sub,
                &format!("{pointer}/{}", esc(name)),
                &format!("{at}/properties/{}", esc(name)),
                numeric,
                seen,
                c,
            );
        }
    }
    if let Some(Value::Object(_)) = o.get("additionalProperties") {
        c.add(
            format!("{at}/additionalProperties"),
            "open_map_values_unsupported",
        );
    }
    if let Some(items) = o.get("items") {
        schema(
            items,
            &format!("{pointer}/*"),
            &format!("{at}/items"),
            numeric,
            seen,
            c,
        );
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(Value::Array(variants)) = o.get(key) {
            for (i, v) in variants.iter().enumerate() {
                schema(v, pointer, &format!("{at}/{key}/{i}"), numeric, seen, c);
            }
        }
    }
}

/// Numeric pointers of `op` that the schema reaches through a literal object
/// property named `*`. A pointer segment `*` denotes array items, so a grammar
/// declared there is ambiguous (a consumer matching typed segments would
/// apply it to array items, never to the literal key); such manifests are
/// rejected by [`parse`], and consumers must refuse operations for which this
/// is non-empty.
pub fn literal_star_pointers(op: &Operation) -> Vec<String> {
    literal_stars(&op.input, &op.output, &op.numeric)
}

fn literal_stars(
    input: &Value,
    output: &Value,
    numeric: &BTreeMap<String, Grammar>,
) -> Vec<String> {
    fn walk(
        s: &Value,
        pointer: &str,
        literal: bool,
        numeric: &BTreeMap<String, Grammar>,
        out: &mut BTreeSet<String>,
    ) {
        // Checked before the subschema's form: a boolean (`true`)
        // subschema behind a literal `*` collides just the same.
        if literal && numeric.contains_key(pointer) {
            out.insert(pointer.to_owned());
        }
        let Some(o) = s.as_object() else {
            return;
        };
        if let Some(props) = o.get("properties").and_then(Value::as_object) {
            for (name, sub) in props {
                let p = format!("{pointer}/{}", esc(name));
                walk(sub, &p, literal || name == "*", numeric, out);
            }
        }
        if let Some(items) = o.get("items") {
            walk(items, &format!("{pointer}/*"), literal, numeric, out);
        }
        for key in ["oneOf", "anyOf"] {
            if let Some(Value::Array(variants)) = o.get(key) {
                for v in variants {
                    walk(v, pointer, literal, numeric, out);
                }
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(input, "/input", false, numeric, &mut out);
    walk(output, "/output", false, numeric, &mut out);
    out.into_iter().collect()
}

fn check_numbers_are_integers(v: &Value, path: &str, c: &mut Checker) {
    match v {
        Value::Number(n) if !(n.is_i64() || n.is_u64()) => c.add(path, "non_integer_number"),
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                check_numbers_are_integers(x, &format!("{path}/{i}"), c);
            }
        }
        Value::Object(o) => {
            for (k, x) in o {
                check_numbers_are_integers(x, &format!("{path}/{}", esc(k)), c);
            }
        }
        _ => {}
    }
}

/// An operation `a.b` and a namespace `a.b.c` cannot coexist in TypeScript.
fn check_namespace_collisions(ops: &[Operation], c: &mut Checker) {
    let functions: BTreeSet<&str> = ops.iter().map(|o| o.name.as_str()).collect();
    for op in ops {
        let mut prefix = String::new();
        for segment in op.name.split('.').take(op.name.split('.').count() - 1) {
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(segment);
            if functions.contains(prefix.as_str()) {
                c.add(
                    format!("/operations[name={}]", op.name),
                    "namespace_collides_with_operation",
                );
            }
        }
    }
}

fn valid_server_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || *x == b'-')
}

fn valid_operation_name(s: &str) -> bool {
    let segments: Vec<&str> = s.split('.').collect();
    segments.len() >= 2
        && segments.len() <= 4
        && segments.iter().all(|seg| {
            let b = seg.as_bytes();
            !b.is_empty()
                && b.len() <= 32
                && b[0].is_ascii_lowercase()
                && b.iter()
                    .all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || *x == b'_')
                && !RESERVED.contains(seg)
        })
}

fn esc(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Program-facing TypeScript declarations for every read operation.
pub fn declarations(m: &Manifest) -> String {
    ts::declarations(m, None)
}

/// Program-facing TypeScript declarations for composed write programs (read
/// operations plus actions marked `staged: true`).
pub fn write_declarations(m: &Manifest) -> String {
    ts::write_declarations(m, None)
}

/// Complete TypeScript SDK document suitable for `<server>://sdk/v1`.
pub fn sdk_document(m: &Manifest) -> String {
    ts::sdk_document(m)
}

/// Help document: an index of topics plus, per topic, the declarations of its
/// read operations and entries for its actions.
pub fn help(m: &Manifest) -> Value {
    let mut topics: BTreeMap<String, Vec<&Operation>> = BTreeMap::new();
    for op in &m.operations {
        let topic = op.name.split('.').next().unwrap_or_default().to_owned();
        topics.entry(topic).or_default().push(op);
    }
    let index: Vec<Value> = topics
        .iter()
        .map(|(t, ops)| {
            let mut names: Vec<_> = ops
                .iter()
                .map(|op| {
                    let name = op.name.split_once('.').expect("validated operation name").1;
                    match op.kind {
                        Kind::Read => name.to_owned(),
                        Kind::Action => format!("{name} (action)"),
                    }
                })
                .collect();
            names.sort_unstable();
            let mut entry = serde_json::json!({
                "topic": t,
                "reads": ops.iter().filter(|o| o.kind == Kind::Read).count(),
                "actions": ops.iter().filter(|o| o.kind == Kind::Action).count(),
                "summary": ts::one_line(&names.join(", "), 96),
            });
            if matches!(t.as_str(), "index" | "all" | "sdk") {
                entry["help"] = serde_json::json!(ops.iter().map(|op| &op.name).min());
            }
            entry
        })
        .collect();
    let mut body = serde_json::Map::new();
    for (t, ops) in &topics {
        let actions: Vec<Value> = ops
            .iter()
            .filter(|o| o.kind == Kind::Action)
            .copied()
            .map(action_help)
            .collect();
        let mut topic_obj = serde_json::json!({
            "declarations": ts::declarations(m, Some(t)),
            "actions": actions,
        });
        if ops.iter().any(|o| o.is_staged_action())
            && let Some(map) = topic_obj.as_object_mut()
        {
            map.insert(
                "write_declarations".into(),
                serde_json::json!(ts::write_declarations(m, Some(t))),
            );
        }
        body.insert(t.clone(), topic_obj);
    }
    serde_json::json!({ "revision": m.revision, "index": index, "topics": body })
}

const SYNTHETIC_STRING_PLACEHOLDERS: &[&str] = &["example", "sample", "placeholder"];
const SYNTHETIC_INT_CANDIDATES: &[i64] = &[1, 0, -1, 10, 100];

fn synth_value(
    schema: &Value,
    pointer: &str,
    numeric: &BTreeMap<String, Grammar>,
    depth: usize,
) -> Option<Value> {
    if depth > 6 {
        return None;
    }
    let obj = schema.as_object()?;

    // Check const/enum FIRST so pinned adopter numeric/string identifiers are never copied.
    if let Some(c) = obj.get("const") {
        if c.is_boolean() || c.is_null() {
            return Some(c.clone());
        }
        if let Some(s) = c.as_str()
            && SYNTHETIC_STRING_PLACEHOLDERS.contains(&s)
        {
            return Some(Value::String(s.to_owned()));
        }
        if let Some(n) = c.as_i64()
            && SYNTHETIC_INT_CANDIDATES.contains(&n)
            && matches!(numeric.get(pointer), Some(Grammar::Int53))
        {
            return Some(serde_json::json!(n));
        }
        return None;
    }
    if let Some(Value::Array(vals)) = obj.get("enum") {
        for cand in vals {
            if cand.is_boolean() || cand.is_null() {
                return Some(cand.clone());
            }
        }
        for &placeholder in SYNTHETIC_STRING_PLACEHOLDERS {
            if vals.iter().any(|v| v.as_str() == Some(placeholder)) {
                return Some(Value::String(placeholder.to_owned()));
            }
        }
        if matches!(numeric.get(pointer), Some(Grammar::Int53)) {
            for &n in SYNTHETIC_INT_CANDIDATES {
                if vals.iter().any(|v| v.as_i64() == Some(n)) {
                    return Some(serde_json::json!(n));
                }
            }
        }
        return None;
    }

    // Check declared numeric grammar at this exact pointer using fixed synthetic candidates only.
    if let Some(g) = numeric.get(pointer) {
        return match g {
            Grammar::Int53 => {
                let min = obj.get("minimum").and_then(Value::as_i64);
                let ex_min = obj.get("exclusiveMinimum").and_then(Value::as_i64);
                let max = obj.get("maximum").and_then(Value::as_i64);
                let ex_max = obj.get("exclusiveMaximum").and_then(Value::as_i64);
                SYNTHETIC_INT_CANDIDATES
                    .iter()
                    .copied()
                    .find(|&cand| {
                        min.is_none_or(|m| cand >= m)
                            && ex_min.is_none_or(|m| cand > m)
                            && max.is_none_or(|m| cand <= m)
                            && ex_max.is_none_or(|m| cand < m)
                    })
                    .map(|v| serde_json::json!(v))
            }
            Grammar::DecimalString => Some(serde_json::json!("1.00")),
            Grammar::IdString => Some(serde_json::json!("id-1")),
            Grammar::ProtocolNumber => None,
        };
    }
    for kw in ["oneOf", "anyOf"] {
        if let Some(Value::Array(branches)) = obj.get(kw) {
            for b in branches {
                if let Some(v) = synth_value(b, pointer, numeric, depth + 1) {
                    return Some(v);
                }
            }
            return None;
        }
    }

    let ty = match obj.get("type") {
        Some(Value::String(t)) => t.as_str(),
        Some(Value::Array(ts)) => ts.iter().find_map(Value::as_str)?,
        _ => return None,
    };
    match ty {
        "null" => Some(Value::Null),
        "boolean" => Some(Value::Bool(false)),
        "string" => {
            let min_len = obj.get("minLength").and_then(Value::as_u64).unwrap_or(1) as usize;
            let max_len = obj.get("maxLength").and_then(Value::as_u64).unwrap_or(64) as usize;
            let mut s = "example".to_owned();
            if s.len() < min_len {
                s = "a".repeat(min_len.min(64));
            }
            if s.len() > max_len {
                s.truncate(max_len);
            }
            if s.len() < min_len {
                return None;
            }
            Some(Value::String(s))
        }
        "array" => {
            let min_items = obj.get("minItems").and_then(Value::as_u64).unwrap_or(0) as usize;
            if min_items > 4 {
                return None;
            }
            let mut items = Vec::with_capacity(min_items);
            if min_items > 0 {
                let item_schema = obj.get("items")?;
                let item_ptr = format!("{pointer}/*");
                let item_val = synth_value(item_schema, &item_ptr, numeric, depth + 1)?;
                if obj.get("uniqueItems").and_then(Value::as_bool) == Some(true) && min_items > 1 {
                    return None;
                }
                for _ in 0..min_items {
                    items.push(item_val.clone());
                }
            }
            Some(Value::Array(items))
        }
        "object" => {
            let mut map = serde_json::Map::new();
            let props = obj.get("properties").and_then(Value::as_object);
            if let Some(Value::Array(req)) = obj.get("required") {
                for key_val in req {
                    let key = key_val.as_str()?;
                    let sub_schema = props.and_then(|p| p.get(key))?;
                    let escaped = key.replace('~', "~0").replace('/', "~1");
                    let sub_ptr = format!("{pointer}/{escaped}");
                    let val = synth_value(sub_schema, &sub_ptr, numeric, depth + 1)?;
                    map.insert(key.to_owned(), val);
                }
            }
            Some(Value::Object(map))
        }
        // Numbers without declared numeric grammar are disallowed by Blitz ingress.
        "integer" | "number" => None,
        _ => None,
    }
}

fn value_obeys_strict_numeric(
    val: &Value,
    pointer: &str,
    numeric: &BTreeMap<String, Grammar>,
) -> bool {
    match val {
        Value::Null | Value::Bool(_) => true,
        Value::String(s) => match numeric.get(pointer) {
            Some(Grammar::DecimalString) => {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.'))
            }
            Some(Grammar::IdString) => !s.is_empty() && s.len() <= 128 && s.is_ascii(),
            Some(Grammar::Int53 | Grammar::ProtocolNumber) => false,
            None => true,
        },
        Value::Number(n) => match numeric.get(pointer) {
            Some(Grammar::Int53) => n
                .as_i64()
                .is_some_and(|v| (-(1_i64 << 53) + 1..=(1_i64 << 53) - 1).contains(&v)),
            _ => false,
        },
        Value::Array(items) => {
            let item_ptr = format!("{pointer}/*");
            items
                .iter()
                .all(|it| value_obeys_strict_numeric(it, &item_ptr, numeric))
        }
        Value::Object(map) => map.iter().all(|(k, v)| {
            let escaped = k.replace('~', "~0").replace('/', "~1");
            let sub_ptr = format!("{pointer}/{escaped}");
            value_obeys_strict_numeric(v, &sub_ptr, numeric)
        }),
    }
}

/// Synthesize a strictly synthetic, schema- and ingress-validated minimal input
/// example for `op` (never copying adopter `examples`/`default`/`const`/`enum`
/// literals). Returns `None` if no bounded valid payload can be constructed.
pub fn synthetic_input_example(op: &Operation) -> Option<Value> {
    const MAX_EXAMPLE_BYTES: usize = 512;
    let candidate = synth_value(&op.input, "/input", &op.numeric, 0)?;
    let bytes = serde_json::to_vec(&candidate).ok()?;
    if bytes.len() > MAX_EXAMPLE_BYTES {
        return None;
    }
    if !value_obeys_strict_numeric(&candidate, "/input", &op.numeric) {
        return None;
    }
    let mut meter = instance::Meter::new(1 << 16, None);
    instance::validate_metered(&op.input, &candidate, &mut meter).ok()?;
    Some(candidate)
}

/// Synthesize a validated `execute` call example for an action operation using
/// approved synthetic placeholders and a valid `OperationId`.
pub fn synthetic_action_example(op: &Operation) -> Option<Value> {
    if op.kind != Kind::Action {
        return None;
    }
    let args = synthetic_input_example(op)?;
    let mut payload = serde_json::json!({
        "action": op.name,
        "arguments": args,
    });
    if op.guarantee.as_deref() == Some("idempotent_by_scoped_id") {
        payload["operation"] = serde_json::json!("op-example-1");
    }
    if serde_json::to_vec(&payload).ok()?.len() > 640 {
        return None;
    }
    Some(payload)
}

fn action_help(o: &Operation) -> Value {
    let mut entry = serde_json::json!({
        "name": o.name,
        "summary": o.summary,
        "arguments": ts::render(&o.input),
        "guarantee": o.guarantee,
        "retry": if o.guarantee.as_deref() == Some("idempotent_by_scoped_id") {
            "replay allowed with the same scoped id"
        } else {
            "never retry after outcome unknown; re-read state and decide"
        },
    });
    if let Some(a) = &o.action
        && let Some(map) = entry.as_object_mut()
    {
        if let Some(domain) = &a.domain {
            map.insert("domain".into(), serde_json::json!(domain));
        }
        if a.staged {
            map.insert("staged".into(), serde_json::json!(true));
        }
        if a.requires_confirmation {
            map.insert("requires_confirmation".into(), serde_json::json!(true));
        }
        if a.long_running {
            map.insert("long_running".into(), serde_json::json!(true));
        }
        if a.external_effects {
            map.insert("external_effects".into(), serde_json::json!(true));
        }
    }
    if let Some(dt) = &o.direct_tool
        && let Some(map) = entry.as_object_mut()
    {
        map.insert("direct_tool".into(), serde_json::json!(dt.name));
    }
    if let Some(example) = synthetic_action_example(o)
        && let Some(map) = entry.as_object_mut()
    {
        map.insert("example".into(), example);
    }
    entry
}

/// Describe one operation without including sibling declarations.
#[cfg(feature = "preview")]
pub fn operation_help(revision: &str, op: &Operation) -> Value {
    let mut entry = serde_json::json!({
        "revision": revision,
        "matched": "operation",
        "operation": op.name,
    });
    match op.kind {
        Kind::Read => entry["declarations"] = serde_json::json!(ts::operation_declaration(op)),
        Kind::Action => {
            let mut action = action_help(op);
            action["output"] = serde_json::json!(ts::render(&op.output));
            entry["actions"] = serde_json::json!([action]);
            if op.is_staged_action() {
                entry["write_declarations"] = serde_json::json!(ts::operation_declaration(op));
            }
        }
    }
    entry
}

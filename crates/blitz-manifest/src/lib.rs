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
    pub budgets: Budgets,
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
    let guarantee = match (kind, o.get("action")) {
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

    Some(Operation {
        name: name.to_owned(),
        kind,
        summary: summary.to_owned(),
        input: input.clone(),
        output: output.clone(),
        numeric,
        guarantee,
        budgets,
    })
}

fn action(
    a: &Value,
    base: &str,
    seen: &BTreeMap<String, &'static str>,
    c: &mut Checker,
) -> Option<String> {
    let Some(o) = a.as_object() else {
        c.add(base, "not_object");
        return None;
    };
    for flag in ["requires_confirmation", "long_running", "external_effects"] {
        match o.get(flag) {
            None | Some(Value::Bool(false)) => {}
            Some(_) => c.add(format!("{base}/{flag}"), "unsupported_in_v1"),
        }
    }
    for key in o.keys() {
        if !matches!(
            key.as_str(),
            "guarantee"
                | "id_field"
                | "requires_confirmation"
                | "long_running"
                | "external_effects"
        ) {
            c.add(format!("{base}/{}", esc(key)), "unknown_field");
        }
    }
    let guarantee = o.get("guarantee").and_then(Value::as_str).unwrap_or("");
    match guarantee {
        "none" => {}
        "idempotent_by_scoped_id" => match o.get("id_field").and_then(Value::as_str) {
            Some(field) if seen.get(field) == Some(&"string") => {}
            Some(_) => c.add(format!("{base}/id_field"), "id_field_not_string_input"),
            None => c.add(format!("{base}/id_field"), "missing"),
        },
        _ => c.add(format!("{base}/guarantee"), "invalid_guarantee"),
    }
    Some(guarantee.to_owned())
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

/// Help document: an index of topics plus, per topic, the declarations of its
/// read operations and describe-only entries for its actions. Actions are
/// listed separately so the runtime can filter them by grant; they are never
/// callable from programs.
pub fn help(m: &Manifest) -> Value {
    let mut topics: BTreeMap<String, Vec<&Operation>> = BTreeMap::new();
    for op in &m.operations {
        let topic = op.name.split('.').next().unwrap_or_default().to_owned();
        topics.entry(topic).or_default().push(op);
    }
    let index: Vec<Value> = topics
        .iter()
        .map(|(t, ops)| {
            serde_json::json!({
                "topic": t,
                "reads": ops.iter().filter(|o| o.kind == Kind::Read).count(),
                "actions": ops.iter().filter(|o| o.kind == Kind::Action).count(),
            })
        })
        .collect();
    let mut body = serde_json::Map::new();
    for (t, ops) in &topics {
        let actions: Vec<Value> = ops
            .iter()
            .filter(|o| o.kind == Kind::Action)
            .map(|o| {
                serde_json::json!({
                    "name": o.name,
                    "summary": o.summary,
                    "arguments": ts::render(&o.input),
                    "guarantee": o.guarantee,
                    "retry": if o.guarantee.as_deref() == Some("idempotent_by_scoped_id") {
                        "replay allowed with the same scoped id"
                    } else {
                        "never retry after outcome unknown; re-read state and decide"
                    },
                })
            })
            .collect();
        body.insert(
            t.clone(),
            serde_json::json!({ "declarations": ts::declarations(m, Some(t)), "actions": actions }),
        );
    }
    serde_json::json!({ "revision": m.revision, "index": index, "topics": body })
}

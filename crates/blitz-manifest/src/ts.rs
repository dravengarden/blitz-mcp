//! TypeScript declaration rendering for the supported JSON Schema subset.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::{Kind, Manifest, Operation};

pub(crate) fn one_line(text: &str, max_bytes: usize) -> String {
    let cleaned = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.len() <= max_bytes {
        return cleaned;
    }
    let mut end = max_bytes - '…'.len_utf8();
    while !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", cleaned[..end].trim_end())
}

fn render_ops<'a>(
    ops: impl Iterator<Item = &'a Operation>,
    topic: Option<&str>,
    annotate_staged: bool,
) -> String {
    #[derive(Default)]
    struct Ns {
        children: BTreeMap<String, Ns>,
        functions: Vec<String>,
    }
    let mut root = Ns::default();
    for op in ops {
        let segments: Vec<&str> = op.name.split('.').collect();
        if topic.is_some_and(|t| segments[0] != t) {
            continue;
        }
        let mut node = &mut root;
        for seg in &segments[..segments.len() - 1] {
            node = node.children.entry((*seg).to_owned()).or_default();
        }
        let summary = one_line(&op.summary, 800).replace("*/", "* /");
        let summary = if annotate_staged && op.is_staged_action() {
            format!("[staged write] {summary}")
        } else {
            summary
        };
        node.functions.push(format!(
            "/** {} */\nfunction {}(input: {}): Promise<{}>;",
            summary,
            segments[segments.len() - 1],
            render(&op.input),
            render(&op.output)
        ));
    }
    fn emit(ns: &Ns, depth: usize, out: &mut String) {
        let pad = "  ".repeat(depth);
        for f in &ns.functions {
            for line in f.lines() {
                out.push_str(&pad);
                out.push_str(line);
                out.push('\n');
            }
        }
        for (name, child) in &ns.children {
            out.push_str(&format!("{pad}namespace {name} {{\n"));
            emit(child, depth + 1, out);
            out.push_str(&format!("{pad}}}\n"));
        }
    }
    let mut out = String::from("declare namespace api {\n");
    emit(&root, 1, &mut out);
    out.push_str("}\n");
    out
}

#[cfg(feature = "preview")]
pub(crate) fn operation_declaration(op: &Operation) -> String {
    render_ops(std::iter::once(op), None, true)
}

/// Render `declare namespace api { ... }` for read operations, optionally
/// restricted to one top-level topic.
pub fn declarations(m: &Manifest, topic: Option<&str>) -> String {
    render_ops(
        m.operations.iter().filter(|o| o.kind == Kind::Read),
        topic,
        false,
    )
}

/// Render `declare namespace api { ... }` for composed write programs: read
/// operations plus actions with `staged: true`.
pub fn write_declarations(m: &Manifest, topic: Option<&str>) -> String {
    render_ops(
        m.operations
            .iter()
            .filter(|o| o.kind == Kind::Read || o.is_staged_action()),
        topic,
        true,
    )
}

/// Render a full TypeScript SDK document suitable for `<server>://sdk/v1`.
pub fn sdk_document(m: &Manifest) -> String {
    let mut out = format!(
        "// {} SDK (server_revision={}, manifest_revision={})\n\n",
        m.server, m.server_revision, m.revision
    );
    let has_staged = m.operations.iter().any(Operation::is_staged_action);
    if has_staged {
        out.push_str("// Read-only programs (`read`) see only read operations.\n");
        out.push_str("// Composed write programs (`execute` with `program` + `operation`) also see `[staged write]` operations.\n");
        out.push_str(&write_declarations(m, None));
    } else {
        out.push_str(&declarations(m, None));
    }
    let actions: Vec<&Operation> = m
        .operations
        .iter()
        .filter(|o| o.kind == Kind::Action)
        .collect();
    if !actions.is_empty() {
        out.push_str("\n// Actions (`execute({ action, arguments, operation })`):\n");
        for op in actions {
            let spec = op.action.as_ref();
            let domain = spec.and_then(|a| a.domain.as_deref()).unwrap_or("default");
            let guarantee = op.guarantee.as_deref().unwrap_or("none");
            let mut flags = Vec::new();
            if let Some(a) = spec {
                if a.staged {
                    flags.push("staged");
                }
                if a.requires_confirmation {
                    flags.push("requires_confirmation");
                }
                if a.long_running {
                    flags.push("long_running");
                }
                if a.external_effects {
                    flags.push("external_effects");
                }
            }
            let flag_str = if flags.is_empty() {
                String::new()
            } else {
                format!(" [{}]", flags.join(", "))
            };
            out.push_str(&format!(
                "// - {} (domain={}, guarantee={}){}: {}\n//   input: {}\n//   output: {}\n",
                op.name,
                domain,
                guarantee,
                flag_str,
                one_line(&op.summary, 800),
                render(&op.input),
                render(&op.output),
            ));
        }
    }
    out
}

/// Render one schema as a TypeScript type expression.
pub fn render(s: &Value) -> String {
    let Some(o) = s.as_object() else {
        return if s == &Value::Bool(false) {
            "never".into()
        } else {
            "unknown".into()
        };
    };
    if let Some(c) = o.get("const") {
        return literal(c);
    }
    if let Some(Value::Array(values)) = o.get("enum") {
        return union(values.iter().map(literal).collect());
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(Value::Array(variants)) = o.get(key) {
            return union(variants.iter().map(render).collect());
        }
    }
    let types: Vec<&str> = match o.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
        _ => return "unknown".into(),
    };
    union(types.iter().map(|t| primitive(t, o)).collect())
}

fn primitive(t: &str, o: &serde_json::Map<String, Value>) -> String {
    match t {
        "string" => "string".into(),
        "integer" | "number" => "number".into(),
        "boolean" => "boolean".into(),
        "null" => "null".into(),
        "array" => {
            let item = o
                .get("items")
                .map(render)
                .unwrap_or_else(|| "unknown".into());
            if item.contains(' ') {
                format!("Array<{item}>")
            } else {
                format!("{item}[]")
            }
        }
        "object" => {
            let required: Vec<&str> = o
                .get("required")
                .and_then(Value::as_array)
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let mut fields = Vec::new();
            if let Some(props) = o.get("properties").and_then(Value::as_object) {
                let mut names: Vec<&String> = props.keys().collect();
                names.sort();
                for name in names {
                    let opt = if required.contains(&name.as_str()) {
                        ""
                    } else {
                        "?"
                    };
                    fields.push(format!("{}{opt}: {}", key(name), render(&props[name])));
                }
            }
            if o.get("additionalProperties") == Some(&Value::Bool(true)) {
                fields.push("[key: string]: unknown".into());
            }
            if fields.is_empty() {
                "{}".into()
            } else {
                format!("{{ {} }}", fields.join("; "))
            }
        }
        _ => "unknown".into(),
    }
}

fn key(name: &str) -> String {
    let b = name.as_bytes();
    let ident = !b.is_empty()
        && (b[0].is_ascii_alphabetic() || b[0] == b'_' || b[0] == b'$')
        && b.iter()
            .all(|x| x.is_ascii_alphanumeric() || *x == b'_' || *x == b'$');
    if ident {
        name.to_owned()
    } else {
        serde_json::to_string(name).unwrap()
    }
}

fn literal(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => serde_json::to_string(s).unwrap(),
        _ => "unknown".into(),
    }
}

fn union(parts: Vec<String>) -> String {
    let mut out = Vec::new();
    for p in parts {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    if out.is_empty() {
        "unknown".into()
    } else {
        out.join(" | ")
    }
}

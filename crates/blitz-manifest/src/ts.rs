//! TypeScript declaration rendering for the supported JSON Schema subset.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::{Kind, Manifest};

/// Render `declare namespace api { ... }` for read operations, optionally
/// restricted to one top-level topic.
pub fn declarations(m: &Manifest, topic: Option<&str>) -> String {
    #[derive(Default)]
    struct Ns {
        children: BTreeMap<String, Ns>,
        functions: Vec<String>,
    }
    let mut root = Ns::default();
    for op in m.operations.iter().filter(|o| o.kind == Kind::Read) {
        let segments: Vec<&str> = op.name.split('.').collect();
        if topic.is_some_and(|t| segments[0] != t) {
            continue;
        }
        let mut node = &mut root;
        for seg in &segments[..segments.len() - 1] {
            node = node.children.entry((*seg).to_owned()).or_default();
        }
        node.functions.push(format!(
            "/** {} */\nfunction {}(input: {}): Promise<{}>;",
            op.summary.replace("*/", "* /"),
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
        serde_json::to_string(name).unwrap_or_default()
    }
}

fn literal(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "unknown".into())
}

fn union(mut parts: Vec<String>) -> String {
    parts.dedup();
    match parts.len() {
        0 => "never".into(),
        1 => parts.remove(0),
        _ => parts.join(" | "),
    }
}

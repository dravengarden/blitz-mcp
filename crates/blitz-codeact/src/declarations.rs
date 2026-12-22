//! Compact TypeScript for a JSON Schema subset. Unsupported or recursive
//! constructs degrade to `unknown`, never to a wrong type.

use blitz_protocol::{MAX_SAFE_INTEGER, compact_json};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// White space as ECMAScript defines it for `\s`.
pub(crate) fn is_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// One line that is safe inside both comment styles.
pub(crate) fn one_line(value: &str) -> String {
    value
        .split(is_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .replace("*/", "* /")
}

fn literal(value: &Value) -> String {
    // Only excessive nesting fails, which no useful literal has.
    compact_json(value)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_else(|| "unknown".into())
}

fn comment(schema: &Map<String, Value>) -> String {
    let mut notes = Vec::new();
    if let Some(Value::String(text)) = schema.get("description") {
        notes.push(text.clone());
    }
    if schema.get("type").is_some_and(|kind| kind == "integer") {
        notes.push("int".into());
    }
    for (low, high, unit) in [
        ("minimum", "maximum", ""),
        ("minLength", "maxLength", " chars"),
        ("minItems", "maxItems", " items"),
    ] {
        // Zod bounds integers by the safe range even when the author did not.
        let bound = |key| {
            schema.get(key).filter(|value| {
                value.is_number() && value.as_i64().map(i64::unsigned_abs) != Some(MAX_SAFE_INTEGER)
            })
        };
        let (min, max) = (bound(low), bound(high));
        if min.is_some() || max.is_some() {
            let text = |value: Option<&Value>| value.map(literal).unwrap_or_default();
            notes.push(format!("{}..{}{unit}", text(min), text(max)));
        }
    }
    if let Some(Value::String(format)) = schema.get("format") {
        notes.push(format.clone());
    }
    if let Some(default) = schema.get("default") {
        notes.push(format!("default {}", literal(default)));
    }
    if notes.is_empty() {
        String::new()
    } else {
        format!(" /* {} */", one_line(&notes.join(", ")))
    }
}

fn union(members: impl Iterator<Item = String>) -> String {
    let mut unique = Vec::new();
    for member in members {
        if !unique.contains(&member) {
            unique.push(member);
        }
    }
    if unique.is_empty() {
        "never".into()
    } else {
        unique.join(" | ")
    }
}

fn array_of(item: &str) -> String {
    if item.contains(['|', '&']) {
        format!("({item})[]")
    } else {
        format!("{item}[]")
    }
}

fn is_identifier(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$')
}

fn required(schema: &Map<String, Value>) -> BTreeSet<&str> {
    schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn object_type(schema: &Map<String, Value>) -> String {
    let empty = Map::new();
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let required = required(schema);
    let additional = schema.get("additionalProperties");
    let extra = additional.filter(|value| value.is_object()).map(type_of);
    let mut names: Vec<&String> = properties.keys().collect();
    names.sort_by_key(|name| (!required.contains(name.as_str()), *name));
    if names.is_empty() {
        return match extra {
            None if additional == Some(&Value::Bool(false)) => "{}".into(),
            None => "Record<string, unknown>".into(),
            Some(extra) => format!("Record<string, {extra}>"),
        };
    }
    let mut fields: Vec<String> = names
        .into_iter()
        .map(|name| {
            let property = &properties[name];
            format!(
                "{}{} {}{}",
                if is_identifier(name) {
                    name.clone()
                } else {
                    literal(&Value::String(name.clone()))
                },
                if required.contains(name.as_str()) {
                    ":"
                } else {
                    "?:"
                },
                type_of(property),
                property.as_object().map(comment).unwrap_or_default()
            )
        })
        .collect();
    // A typed index signature would conflict with differently typed properties.
    if extra.is_some() {
        fields.push("[key: string]: unknown".into());
    }
    format!("{{ {} }}", fields.join("; "))
}

pub(crate) fn type_of(schema: &Value) -> String {
    let Value::Object(schema) = schema else {
        return "unknown".into();
    };
    if let Some(value) = schema.get("const") {
        return literal(value);
    }
    if let Some(Value::Array(values)) = schema.get("enum") {
        return union(values.iter().map(literal));
    }
    if let Some(Value::Array(members)) = schema.get("anyOf").or_else(|| schema.get("oneOf")) {
        return union(members.iter().map(type_of));
    }
    if let Some(Value::Array(members)) = schema.get("allOf") {
        let members: Vec<String> = members
            .iter()
            .map(type_of)
            .map(|member| {
                if member.contains('|') {
                    format!("({member})")
                } else {
                    member
                }
            })
            .collect();
        return members.join(" & ");
    }
    match schema.get("type") {
        Some(Value::Array(kinds)) => union(kinds.iter().map(|kind| {
            let mut schema = schema.clone();
            schema.insert("type".into(), kind.clone());
            type_of(&Value::Object(schema))
        })),
        Some(Value::String(kind)) => match kind.as_str() {
            "string" | "boolean" | "null" => kind.clone(),
            "number" | "integer" => "number".into(),
            "array" => array_type(schema),
            "object" => object_type(schema),
            _ => "unknown".into(),
        },
        _ => "unknown".into(),
    }
}

fn array_type(schema: &Map<String, Value>) -> String {
    let items = schema.get("items");
    let Some(Value::Array(prefix)) = schema.get("prefixItems") else {
        return array_of(&items.map_or_else(|| "unknown".into(), type_of));
    };
    let mut members: Vec<String> = prefix.iter().map(type_of).collect();
    if let Some(rest) = items.filter(|items| items.is_object()) {
        members.push(format!("...{}", array_of(&type_of(rest))));
    }
    format!("[{}]", members.join(", "))
}

pub(crate) fn parameter_list(schema: &Value) -> String {
    let optional = schema
        .as_object()
        .is_none_or(|schema| required(schema).is_empty());
    format!(
        "(input{}: {})",
        if optional { "?" } else { "" },
        type_of(schema)
    )
}

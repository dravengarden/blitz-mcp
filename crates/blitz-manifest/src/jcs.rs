//! RFC 8785 (JCS) serialization for manifests, whose numbers are integers.

use serde_json::Value;

/// Canonical serialization. Object keys are ordered by UTF-16 code units and
/// strings use the ECMAScript `JSON.stringify` escaping that JCS requires.
/// Non-integer numbers are rejected by manifest validation beforehand; if one
/// reaches here it is written with serde_json's shortest form.
pub fn canonical(v: &Value) -> String {
    let mut out = String::new();
    write(v, &mut out);
    out
}

fn write(v: &Value, out: &mut String) {
    match v {
        Value::String(s) => string(s, out),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(x, out);
            }
            out.push(']');
        }
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                string(k, out);
                out.push(':');
                write(&o[k], out);
            }
            out.push('}');
        }
        scalar => write_scalar(scalar, out),
    }
}

/// Null, a boolean or a number (containers and strings are written by
/// their own functions; anything else writes nothing).
pub(crate) fn write_scalar(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        _ => {}
    }
}

/// A canonical string literal.
pub(crate) fn write_string(s: &str, out: &mut String) {
    string(s, out);
}

fn string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn orders_keys_by_utf16_and_escapes_like_ecmascript() {
        let v = json!({"\u{ffff}": "a", "\u{1F600}": "b", "id": "a\u{1}b\nc"});
        assert_eq!(
            canonical(&v),
            "{\"id\":\"a\\u0001b\\nc\",\"\u{1F600}\":\"b\",\"\u{ffff}\":\"a\"}"
        );
    }
}

//! Instance validation for the manifest's supported JSON Schema subset.
//!
//! The broker uses this to enforce operation input schemas before dispatch
//! and output schemas before releasing a result to a program.

use serde_json::Value;

/// Validate `v` against `schema`; on failure return the JSON Pointer of the
/// first offending location (schema-derived, never echoing values).
pub fn validate(schema: &Value, v: &Value) -> Result<(), String> {
    check(schema, v, "")
}

fn fail<T>(path: &str) -> Result<T, String> {
    Err(if path.is_empty() {
        "/".into()
    } else {
        path.to_owned()
    })
}

fn type_ok(t: &str, v: &Value) -> bool {
    match t {
        "null" => v.is_null(),
        "boolean" => v.is_boolean(),
        "string" => v.is_string(),
        "integer" => v.is_i64() || v.is_u64(),
        "number" => v.is_number(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => false,
    }
}

fn check(s: &Value, v: &Value, path: &str) -> Result<(), String> {
    let o = match s {
        Value::Bool(true) => return Ok(()),
        Value::Bool(false) => return fail(path),
        Value::Object(o) => o,
        _ => return fail(path),
    };
    if let Some(c) = o.get("const")
        && c != v
    {
        return fail(path);
    }
    if let Some(Value::Array(e)) = o.get("enum")
        && !e.contains(v)
    {
        return fail(path);
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(Value::Array(variants)) = o.get(key) {
            let n = variants
                .iter()
                .filter(|x| check(x, v, path).is_ok())
                .count();
            let ok = if key == "oneOf" { n == 1 } else { n >= 1 };
            if !ok {
                return fail(path);
            }
        }
    }
    match o.get("type") {
        Some(Value::String(t)) if !type_ok(t, v) => return fail(path),
        Some(Value::Array(ts)) if !ts.iter().filter_map(Value::as_str).any(|t| type_ok(t, v)) => {
            return fail(path);
        }
        _ => {}
    }
    // Exact integer comparison over i128 (manifests hold only integers).
    let wide = |x: &Value| {
        x.as_i64()
            .map(i128::from)
            .or_else(|| x.as_u64().map(i128::from))
    };
    let bound = |k: &str| o.get(k).and_then(wide);
    if let Some(n) = wide(v)
        && (bound("minimum").is_some_and(|m| n < m)
            || bound("maximum").is_some_and(|m| n > m)
            || bound("exclusiveMinimum").is_some_and(|m| n <= m)
            || bound("exclusiveMaximum").is_some_and(|m| n >= m))
    {
        return fail(path);
    }
    if let Some(s) = v.as_str()
        && (bound("minLength").is_some_and(|m| (s.chars().count() as i128) < m)
            || bound("maxLength").is_some_and(|m| (s.chars().count() as i128) > m))
    {
        return fail(path);
    }
    if let Some(a) = v.as_array() {
        let len = a.len() as i128;
        if bound("minItems").is_some_and(|m| len < m) || bound("maxItems").is_some_and(|m| len > m)
        {
            return fail(path);
        }
        if o.get("uniqueItems") == Some(&Value::Bool(true)) {
            // Linear: canonical (key-sorted) serializations in a hash set.
            let mut seen = std::collections::HashSet::with_capacity(a.len());
            for (i, x) in a.iter().enumerate() {
                if !seen.insert(crate::canonical(x)) {
                    return fail(&format!("{path}/{i}"));
                }
            }
        }
        if let Some(items) = o.get("items") {
            for (i, x) in a.iter().enumerate() {
                check(items, x, &format!("{path}/{i}"))?;
            }
        }
    }
    if let Some(m) = v.as_object() {
        let props = o.get("properties").and_then(Value::as_object);
        if let Some(Value::Array(req)) = o.get("required") {
            for r in req.iter().filter_map(Value::as_str) {
                if !m.contains_key(r) {
                    return fail(&format!("{path}/{}", esc(r)));
                }
            }
        }
        let closed = o.get("additionalProperties") == Some(&Value::Bool(false));
        for (k, x) in m {
            let p = format!("{path}/{}", esc(k));
            match props.and_then(|ps| ps.get(k)) {
                Some(sub) => check(sub, x, &p)?,
                // Unknown keys are user-controlled; report the parent only.
                None if closed => return fail(path),
                None => {}
            }
        }
    }
    Ok(())
}

fn esc(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use super::validate;
    use serde_json::json;

    #[test]
    fn subset_rules() {
        let s = json!({"type":"object","required":["id"],"additionalProperties":false,
            "properties":{"id":{"type":"string","maxLength":3},"n":{"type":"integer","minimum":1},
            "t":{"enum":["a","b"]},"xs":{"type":"array","items":{"type":"integer"},"maxItems":2},
            "o":{"oneOf":[{"type":"string"},{"type":"null"}]}}});
        assert!(validate(&s, &json!({"id":"abc","n":1,"t":"a","xs":[1,2],"o":null})).is_ok());
        assert_eq!(validate(&s, &json!({})), Err("/id".into()));
        assert_eq!(validate(&s, &json!({"id":"abcd"})), Err("/id".into()));
        assert_eq!(validate(&s, &json!({"id":"a","n":0})), Err("/n".into()));
        assert_eq!(
            validate(&s, &json!({"id":"a","secret_key":1})),
            Err("/".into())
        );
        assert_eq!(
            validate(&s, &json!({"id":"a","xs":[1,"x"]})),
            Err("/xs/1".into())
        );
        assert_eq!(
            validate(&s, &json!({"id":"a","xs":[1,2,3]})),
            Err("/xs".into())
        );
        assert_eq!(validate(&s, &json!({"id":"a","t":"c"})), Err("/t".into()));
        assert_eq!(validate(&s, &json!({"id":"a","o":1})), Err("/o".into()));
        let u = json!({"type":"array","uniqueItems":true,"items":{"type":"integer","maximum":18446744073709551615u64}});
        assert_eq!(validate(&u, &json!([1, 1])), Err("/1".into()));
        assert!(validate(&u, &json!([1, 18446744073709551615u64])).is_ok());
    }
}

//! Instance validation for the manifest's supported JSON Schema subset.
//!
//! The broker uses this to enforce operation input schemas before dispatch
//! and output schemas before releasing a result to a program. Untrusted
//! values are validated with [`validate_metered`]: every visited node, enum
//! or const comparison, string length scan, map lookup and unique-item key is
//! charged against a work allowance ([`Meter`]) whose deadline is checked as
//! work accrues. The current location is one shared segment stack (no
//! per-item path strings); a JSON Pointer is built only for a failure that is
//! reported, never inside `oneOf`/`anyOf` variant trials.

use std::time::Instant;

use serde_json::Value;

/// Work units between deadline checks.
const DEADLINE_STRIDE: u64 = 1024;

/// Work and time allowance shared by one validation (or by several stages of
/// one request, such as grammar matching followed by schema validation).
#[derive(Debug, Clone)]
pub struct Meter {
    limit: u64,
    used: u64,
    deadline: Option<Instant>,
}

/// Why metered work stopped before reaching a verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The work allowance is spent.
    Work,
    /// The deadline has passed.
    Deadline,
}

impl Meter {
    pub fn new(limit: u64, deadline: Option<Instant>) -> Self {
        Self {
            limit,
            used: 0,
            deadline,
        }
    }

    /// No work limit and no deadline (trusted values only).
    pub fn unlimited() -> Self {
        Self::new(u64::MAX, None)
    }

    /// Work charged so far.
    pub fn used(&self) -> u64 {
        self.used
    }

    /// Charge `n` units; checks the deadline whenever a stride boundary is
    /// crossed.
    pub fn charge(&mut self, n: u64) -> Result<(), Stop> {
        let before = self.used;
        self.used = self.used.saturating_add(n);
        if self.used > self.limit {
            return Err(Stop::Work);
        }
        if let Some(d) = self.deadline
            && before / DEADLINE_STRIDE != self.used / DEADLINE_STRIDE
            && Instant::now() >= d
        {
            return Err(Stop::Deadline);
        }
        Ok(())
    }
}

/// Outcome of a metered validation that did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The value does not satisfy the schema; JSON Pointer of the first
    /// offending location (schema-derived, never echoing values).
    Invalid(String),
    /// Work or time ran out before a verdict.
    Stopped(Stop),
}

impl From<Stop> for Error {
    fn from(s: Stop) -> Self {
        Error::Stopped(s)
    }
}

/// Validate `v` against `schema`; on failure return the JSON Pointer of the
/// first offending location (schema-derived, never echoing values).
pub fn validate(schema: &Value, v: &Value) -> Result<(), String> {
    match validate_metered(schema, v, &mut Meter::unlimited()) {
        Ok(()) => Ok(()),
        Err(Error::Invalid(p)) => Err(p),
        // Unreachable without a limit or deadline; fail closed regardless.
        Err(Error::Stopped(_)) => Err("/".into()),
    }
}

/// Validate `v` against `schema`, charging all work to `meter`.
pub fn validate_metered(schema: &Value, v: &Value, meter: &mut Meter) -> Result<(), Error> {
    let mut c = Check {
        meter,
        path: Vec::new(),
        paths: true,
    };
    c.check(schema, v)
}

#[derive(Clone, Copy)]
enum Seg<'a> {
    Index(usize),
    Key(&'a str),
}

struct Check<'m, 'a> {
    meter: &'m mut Meter,
    path: Vec<Seg<'a>>,
    /// Build pointers for failures (off while trying variants).
    paths: bool,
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

/// Comparison cost of a trusted (schema-side) value: nodes plus string bytes.
fn weight(x: &Value) -> u64 {
    match x {
        Value::String(s) => 1 + s.len() as u64,
        Value::Array(a) => 1 + a.iter().map(weight).sum::<u64>(),
        Value::Object(o) => {
            1 + o
                .iter()
                .map(|(k, y)| k.len() as u64 + weight(y))
                .sum::<u64>()
        }
        _ => 1,
    }
}

impl<'a> Check<'_, 'a> {
    fn fail<T>(&self) -> Result<T, Error> {
        if !self.paths {
            return Err(Error::Invalid(String::new()));
        }
        if self.path.is_empty() {
            return Err(Error::Invalid("/".into()));
        }
        let mut p = String::new();
        for s in &self.path {
            p.push('/');
            match s {
                Seg::Index(i) => p.push_str(&i.to_string()),
                Seg::Key(k) => p.push_str(&esc(k)),
            }
        }
        Err(Error::Invalid(p))
    }

    /// Fail at the location one segment below the current one.
    fn fail_at<T>(&mut self, seg: Seg<'a>) -> Result<T, Error> {
        self.path.push(seg);
        let r = self.fail();
        self.path.pop();
        r
    }

    fn check(&mut self, s: &'a Value, v: &'a Value) -> Result<(), Error> {
        self.meter.charge(1)?;
        let o = match s {
            Value::Bool(true) => return Ok(()),
            Value::Bool(false) => return self.fail(),
            Value::Object(o) => o,
            _ => return self.fail(),
        };
        if let Some(c) = o.get("const") {
            self.meter.charge(weight(c))?;
            if c != v {
                return self.fail();
            }
        }
        if let Some(Value::Array(e)) = o.get("enum") {
            let mut found = false;
            for x in e {
                self.meter.charge(weight(x))?;
                if x == v {
                    found = true;
                    break;
                }
            }
            if !found {
                return self.fail();
            }
        }
        for key in ["oneOf", "anyOf"] {
            if let Some(Value::Array(variants)) = o.get(key) {
                let (depth, paths) = (self.path.len(), self.paths);
                self.paths = false;
                let mut n = 0usize;
                for x in variants {
                    let r = self.check(x, v);
                    self.path.truncate(depth);
                    match r {
                        Ok(()) => n += 1,
                        Err(Error::Invalid(_)) => {}
                        Err(stop) => {
                            self.paths = paths;
                            return Err(stop);
                        }
                    }
                    if key == "oneOf" && n > 1 {
                        break;
                    }
                }
                self.paths = paths;
                let ok = if key == "oneOf" { n == 1 } else { n >= 1 };
                if !ok {
                    return self.fail();
                }
            }
        }
        match o.get("type") {
            Some(Value::String(t)) if !type_ok(t, v) => return self.fail(),
            Some(Value::Array(ts)) => {
                self.meter.charge(ts.len() as u64)?;
                if !ts.iter().filter_map(Value::as_str).any(|t| type_ok(t, v)) {
                    return self.fail();
                }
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
            return self.fail();
        }
        if let Some(s) = v.as_str()
            && (o.contains_key("minLength") || o.contains_key("maxLength"))
        {
            self.meter.charge(1 + s.len() as u64 / 64)?;
            let n = s.chars().count() as i128;
            if bound("minLength").is_some_and(|m| n < m)
                || bound("maxLength").is_some_and(|m| n > m)
            {
                return self.fail();
            }
        }
        if let Some(a) = v.as_array() {
            let len = a.len() as i128;
            if bound("minItems").is_some_and(|m| len < m)
                || bound("maxItems").is_some_and(|m| len > m)
            {
                return self.fail();
            }
            if o.get("uniqueItems") == Some(&Value::Bool(true)) {
                // Linear: canonical (key-sorted) serializations in a hash
                // set, each charged by its length.
                let mut seen = std::collections::HashSet::with_capacity(a.len());
                for (i, x) in a.iter().enumerate() {
                    let key = crate::canonical(x);
                    self.meter.charge(1 + key.len() as u64 / 16)?;
                    if !seen.insert(key) {
                        return self.fail_at(Seg::Index(i));
                    }
                }
            }
            if let Some(items) = o.get("items") {
                for (i, x) in a.iter().enumerate() {
                    self.path.push(Seg::Index(i));
                    self.check(items, x)?;
                    self.path.pop();
                }
            }
        }
        if let Some(m) = v.as_object() {
            let props = o.get("properties").and_then(Value::as_object);
            if let Some(Value::Array(req)) = o.get("required") {
                for r in req.iter().filter_map(Value::as_str) {
                    self.meter.charge(1 + r.len() as u64 / 64)?;
                    if !m.contains_key(r) {
                        // Schema-derived name: safe to report.
                        return self.fail_at(Seg::Key(r));
                    }
                }
            }
            let closed = o.get("additionalProperties") == Some(&Value::Bool(false));
            for (k, x) in m {
                // Map lookups compare the (untrusted) key.
                self.meter.charge(1 + k.len() as u64 / 64)?;
                match props.and_then(|ps| ps.get(k)) {
                    Some(sub) => {
                        self.path.push(Seg::Key(k));
                        self.check(sub, x)?;
                        self.path.pop();
                    }
                    // Unknown keys are user-controlled; report the parent only.
                    None if closed => return self.fail(),
                    None => {}
                }
            }
        }
        Ok(())
    }
}

fn esc(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use super::{Error, Meter, Stop, validate, validate_metered};
    use serde_json::json;
    use std::time::{Duration, Instant};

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
        // Nested required fields and escaped keys keep their pointers.
        let n = json!({"type":"object","properties":{"a/b":{"type":"object","required":["c~d"]}}});
        assert_eq!(validate(&n, &json!({"a/b": {}})), Err("/a~1b/c~0d".into()));
        // A failing variant inside an item does not leak into the pointer.
        let v = json!({"type":"array","items":{"anyOf":[{"type":"string"},{"type":"integer"}],"maxLength":1}});
        assert_eq!(validate(&v, &json!(["a", 1, "bb"])), Err("/2".into()));
    }

    #[test]
    fn metered_validation_charges_work_and_checks_the_deadline() {
        let s = json!({"type":"array","items":{"enum":["a","b","c","d"]}});
        let v = json!(vec!["d"; 10_000]);
        let mut m = Meter::new(u64::MAX, None);
        assert!(validate_metered(&s, &v, &mut m).is_ok());
        // Enum scans are charged per compared entry, not per value.
        assert!(m.used() >= 10_000 * 8, "{}", m.used());
        assert_eq!(
            validate_metered(&s, &v, &mut Meter::new(1000, None)),
            Err(Error::Stopped(Stop::Work))
        );
        assert_eq!(
            validate_metered(&s, &v, &mut Meter::new(u64::MAX, Some(Instant::now()))),
            Err(Error::Stopped(Stop::Deadline))
        );
        // Work stops inside variant trials too.
        let any = json!({"type":"array","items":{"anyOf":[{"const":"x"},{"type":"string"}]}});
        assert_eq!(
            validate_metered(&any, &v, &mut Meter::new(100, None)),
            Err(Error::Stopped(Stop::Work))
        );
    }

    #[test]
    fn long_ancestor_keys_are_not_copied_per_item() {
        let key = "k".repeat(400_000);
        let s = json!({"type":"object","properties":{ key.clone(): {"type":"array","items":{"type":"string"}}}});
        let v = json!({ key: vec![""; 150_000] });
        let started = Instant::now();
        let mut m = Meter::new(1 << 24, None);
        assert!(validate_metered(&s, &v, &mut m).is_ok());
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(m.used() < 1 << 20, "{}", m.used());
    }
}

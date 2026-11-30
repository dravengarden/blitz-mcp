//! Instance validation for the manifest's supported JSON Schema subset.
//!
//! The broker uses this to enforce operation input schemas before dispatch
//! and output schemas before releasing a result to a program. Untrusted
//! values are validated with [`validate_metered`]: every visited node, enum
//! or const comparison, string length scan, map lookup and unique-item key is
//! charged against a work allowance ([`Meter`]) whose deadline is checked as
//! work accrues. Unique-item keys are charged while they are built (nodes,
//! bytes written and key sorting before it happens), and the set of seen
//! keys grows one item at a time, stopping at the first duplicate. The current location is one shared segment stack (no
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
                    // `oneOf` is decided by a second match, `anyOf` by the
                    // first.
                    if (key == "oneOf" && n > 1) || (key == "anyOf" && n >= 1) {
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
                // set that grows per item (no up-front allocation for the
                // whole array). Each key is charged while it is built, so
                // work stops mid-item, and the scan stops at the first
                // duplicate.
                let mut seen = std::collections::HashSet::new();
                for (i, x) in a.iter().enumerate() {
                    let mut key = String::new();
                    canonical_metered(x, &mut key, self.meter)?;
                    // Hashing and storing the key: one more pass over it.
                    self.meter.charge(1 + key.len() as u64)?;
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

/// [`crate::canonical`] into `out`, charging `meter` before or while each
/// part is produced: one unit per node, every byte written (a string's raw
/// length before it is escaped, any escape growth after), and an object's
/// key sort (`(n + key bytes) x (1 + log2 n)`, an upper bound on merge-sort
/// comparison work) before sorting. Recursion follows the value's depth,
/// which callers bound (as for validation itself).
fn canonical_metered(v: &Value, out: &mut String, meter: &mut Meter) -> Result<(), Stop> {
    meter.charge(1)?;
    match v {
        Value::String(s) => string_metered(s, out, meter)?,
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical_metered(x, out, meter)?;
            }
            out.push(']');
        }
        Value::Object(o) => {
            let n = o.len() as u64;
            let key_bytes: u64 = o.keys().map(|k| k.len() as u64).sum();
            let log = u64::from(64 - n.leading_zeros());
            meter.charge(n.saturating_add(key_bytes).saturating_mul(1 + log))?;
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                string_metered(k, out, meter)?;
                out.push(':');
                canonical_metered(&o[k], out, meter)?;
            }
            out.push('}');
        }
        // Null, booleans and integers: at most a few dozen bytes each.
        x => {
            let before = out.len();
            crate::jcs::write_scalar(x, out);
            meter.charge((out.len() - before) as u64)?;
        }
    }
    Ok(())
}

/// One canonical string: its raw length (plus quotes) is charged before it
/// is written, any escape growth after.
fn string_metered(s: &str, out: &mut String, meter: &mut Meter) -> Result<(), Stop> {
    let raw = 2 + s.len() as u64;
    meter.charge(raw)?;
    let before = out.len();
    crate::jcs::write_string(s, out);
    meter.charge(((out.len() - before) as u64).saturating_sub(raw))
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
    fn unique_items_stop_at_the_first_duplicate_and_meter_key_building() {
        let u = json!({"type":"array","uniqueItems":true});
        // A duplicate among the first items stops the scan: the work does
        // not depend on the rest of the array.
        let mut big = vec![json!("a"), json!("a")];
        big.extend((0..200_000).map(|i| json!(i)));
        let v = json!(big);
        let mut m = Meter::new(u64::MAX, None);
        assert_eq!(
            validate_metered(&u, &v, &mut m),
            Err(Error::Invalid("/1".into()))
        );
        assert!(m.used() < 100, "{}", m.used());
        // One huge item: key construction is charged before the string is
        // copied, so a small allowance stops before the copy.
        let huge = json!([{"b": "x".repeat(1 << 20), "a": 1}]);
        let mut m = Meter::new(10_000, None);
        assert_eq!(
            validate_metered(&u, &huge, &mut m),
            Err(Error::Stopped(Stop::Work))
        );
        // Key sorting is charged before it happens.
        let wide: serde_json::Map<String, serde_json::Value> = (0..10_000)
            .map(|i| (format!("k{i}"), json!(null)))
            .collect();
        let mut m = Meter::new(50_000, None);
        assert_eq!(
            validate_metered(&u, &json!([wide]), &mut m),
            Err(Error::Stopped(Stop::Work))
        );
        // Escapes and key order still follow RFC 8785.
        assert_eq!(
            validate(&u, &json!([{"b": "\u{1}", "a": 1}, {"a": 1, "b": "\u{1}"}])),
            Err("/1".into())
        );
        assert!(validate(&u, &json!([{"a": 1}, {"a": "1"}, [1], "1", 1, null, true])).is_ok());
    }

    #[test]
    fn any_of_stops_at_the_first_match() {
        let any = json!({"anyOf":[{"type":"string"},{"enum": vec!["y"; 1000]}]});
        let mut m = Meter::new(u64::MAX, None);
        assert!(validate_metered(&any, &json!("x"), &mut m).is_ok());
        // The second variant's enum scan never runs.
        assert!(m.used() < 10, "{}", m.used());
        // `oneOf` still needs every variant to rule out a second match.
        let one = json!({"oneOf":[{"type":"string"},{"enum": vec!["y"; 1000]}]});
        let mut m = Meter::new(u64::MAX, None);
        assert!(validate_metered(&one, &json!("x"), &mut m).is_ok());
        assert!(m.used() > 1000, "{}", m.used());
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

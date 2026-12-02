//! Sandbox-free operation input and output validation shared across direct
//! tools and single-action writes.
//!
//! Enforces the same strict raw-ingress numeric grammar, work metering,
//! deadline cutoff, nesting-depth cap, serialized byte ceiling, and output
//! schema validation as the sandboxed broker.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::Instant;

use blitz_core::dispatch::Output;
use blitz_core::ingress::{Canon, Grammar, Raw, parse, to_json};
use blitz_manifest::Operation;
use blitz_manifest::instance::{self, Meter, Stop};
use serde_json::Value;

pub const MAX_RESULT_DEPTH: usize = 64;
pub const MAX_INPUT_WORK: u64 = 1 << 24;
pub const MAX_OUTPUT_WORK: u64 = 1 << 24;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Pat {
    Item,
    Key(String),
}

#[derive(Debug, Clone, Copy)]
enum Seg<'a> {
    Item,
    Key(&'a str),
}

impl Pat {
    fn matches(&self, seg: &Seg<'_>) -> (bool, u64) {
        match (self, seg) {
            (Pat::Item, Seg::Item) => (true, 1),
            (Pat::Key(k), Seg::Key(h)) if k.len() == h.len() => (k == h, 1 + k.len() as u64),
            _ => (false, 1),
        }
    }
}

struct Matcher<'n> {
    numeric: &'n [(Vec<Pat>, Grammar)],
    live: Vec<usize>,
    frames: Vec<usize>,
}

impl<'n> Matcher<'n> {
    fn new(numeric: &'n [(Vec<Pat>, Grammar)]) -> Self {
        Self {
            numeric,
            live: (0..numeric.len()).collect(),
            frames: vec![0],
        }
    }

    fn depth(&self) -> usize {
        self.frames.len() - 1
    }

    fn push(&mut self, seg: Seg<'_>, meter: &mut Meter) -> Result<(), Stop> {
        let d = self.depth();
        let (start, end) = (self.frames[d], self.live.len());
        self.frames.push(end);
        for i in start..end {
            let idx = self.live[i];
            let (hit, cost) = match self.numeric[idx].0.get(d) {
                Some(p) => p.matches(&seg),
                None => (false, 1),
            };
            meter.charge(cost)?;
            if hit {
                self.live.push(idx);
            }
        }
        Ok(())
    }

    fn pop(&mut self) {
        if self.frames.len() > 1
            && let Some(start) = self.frames.pop()
        {
            self.live.truncate(start);
        }
    }

    fn declared(&self, meter: &mut Meter) -> Result<Option<Grammar>, Stop> {
        let d = self.depth();
        for &idx in &self.live[self.frames[d]..] {
            meter.charge(1)?;
            let (p, g) = &self.numeric[idx];
            if p.len() == d {
                return Ok(Some(*g));
            }
        }
        Ok(None)
    }
}

fn grammar(g: &blitz_manifest::Grammar) -> Grammar {
    match g {
        blitz_manifest::Grammar::Int53 => Grammar::Int53,
        blitz_manifest::Grammar::DecimalString => Grammar::DecimalString,
        blitz_manifest::Grammar::IdString => Grammar::IdString,
        blitz_manifest::Grammar::ProtocolNumber => Grammar::ProtocolNumber,
    }
}

fn unescape(seg: &str) -> String {
    seg.replace("~1", "/").replace("~0", "~")
}

fn patterns(
    numeric: &BTreeMap<String, blitz_manifest::Grammar>,
    prefix: &str,
) -> Vec<(Vec<Pat>, Grammar)> {
    numeric
        .iter()
        .filter_map(|(k, g)| {
            let rest = k.strip_prefix(prefix)?;
            if !(rest.is_empty() || rest.starts_with('/')) {
                return None;
            }
            let pattern = rest
                .split('/')
                .skip(1)
                .map(|seg| match seg {
                    "*" => Pat::Item,
                    key => Pat::Key(unescape(key)),
                })
                .collect();
            Some((pattern, grammar(g)))
        })
        .collect()
}

fn stop_code_input(s: Stop) -> &'static str {
    match s {
        Stop::Work => "invalid_argument",
        Stop::Deadline => "deadline_exceeded",
    }
}

fn stop_code_output(s: Stop) -> &'static str {
    match s {
        Stop::Work => "backend_error",
        Stop::Deadline => "deadline_exceeded",
    }
}

/// `-?(0|[1-9][0-9]*)(\.[0-9]+)?`
fn is_decimal(s: &str) -> bool {
    let u = s.strip_prefix('-').unwrap_or(s);
    let (i, f) = u.split_once('.').map_or((u, None), |(i, f)| (i, Some(f)));
    !i.is_empty()
        && i.bytes().all(|b| b.is_ascii_digit())
        && (i == "0" || !i.starts_with('0'))
        && f.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
}

struct InputCheck<'n, 'm> {
    matcher: Matcher<'n>,
    meter: &'m mut Meter,
}

impl InputCheck<'_, '_> {
    fn undeclared_here(&mut self) -> Result<(), &'static str> {
        match self.matcher.declared(self.meter).map_err(stop_code_input)? {
            None => Ok(()),
            Some(_) => Err("invalid_argument"),
        }
    }

    fn walk(&mut self, v: &Raw) -> Result<Canon, &'static str> {
        self.meter.charge(1).map_err(stop_code_input)?;
        if matches!(v, Raw::Bool(_) | Raw::Arr(_) | Raw::Obj(_)) {
            self.undeclared_here()?;
        }
        Ok(match v {
            Raw::Null => Canon::Null,
            Raw::Bool(b) => Canon::Bool(*b),
            Raw::Num(token) => match self.matcher.declared(self.meter).map_err(stop_code_input)? {
                None => return Err("undeclared_number"),
                Some(Grammar::DecimalString | Grammar::IdString) => {
                    return Err("number_for_string_field");
                }
                Some(Grammar::ProtocolNumber) => return Err("protocol_number_not_digestible"),
                Some(Grammar::Int53) => {
                    let u = token.strip_prefix('-').unwrap_or(token);
                    if u.is_empty()
                        || !u.bytes().all(|b| b.is_ascii_digit())
                        || (u != "0" && u.starts_with('0'))
                    {
                        return Err("not_int53");
                    }
                    if token == "-0" {
                        return Err("negative_zero");
                    }
                    let magnitude: u64 = u.parse().unwrap_or(u64::MAX);
                    if magnitude >= 1 << 53 {
                        return Err("int53_out_of_range");
                    }
                    Canon::Int(token.parse().unwrap_or_default())
                }
            },
            Raw::Str(text) => {
                match self.matcher.declared(self.meter).map_err(stop_code_input)? {
                    Some(Grammar::DecimalString) if !is_decimal(text) => {
                        return Err("not_decimal_string");
                    }
                    Some(Grammar::IdString) if text.len() > 128 => return Err("id_too_long"),
                    Some(Grammar::Int53) => return Err("string_for_number_field"),
                    _ => {}
                }
                Canon::Str(text.clone())
            }
            Raw::Arr(items) => {
                let mut out = Vec::with_capacity(items.len());
                for x in items {
                    self.matcher
                        .push(Seg::Item, self.meter)
                        .map_err(stop_code_input)?;
                    let c = self.walk(x);
                    self.matcher.pop();
                    out.push(c?);
                }
                Canon::Arr(out)
            }
            Raw::Obj(map) => {
                let mut out = BTreeMap::new();
                for (k, x) in map {
                    self.matcher
                        .push(Seg::Key(k), self.meter)
                        .map_err(stop_code_input)?;
                    let c = self.walk(x);
                    self.matcher.pop();
                    out.insert(k.clone(), c?);
                }
                Canon::Obj(out)
            }
        })
    }
}

/// Validate a pre-parsed [`Raw`] arguments object (preserving duplicate-key and
/// raw numeric literal checks from wire bytes) against `op`'s numeric grammar
/// and JSON Schema under one bounded work allowance and deadline.
pub fn validate_parsed_input(
    op: &Operation,
    raw: &Raw,
    deadline: Instant,
) -> Result<Canon, &'static str> {
    if !blitz_manifest::literal_star_pointers(op).is_empty() {
        return Err("runtime_unavailable");
    }
    if !matches!(raw, Raw::Obj(_)) {
        return Err("arguments_not_object");
    }
    let numeric = patterns(&op.numeric, "/input");
    let mut meter = Meter::new(MAX_INPUT_WORK, Some(deadline));
    let canon = InputCheck {
        matcher: Matcher::new(&numeric),
        meter: &mut meter,
    }
    .walk(raw)?;
    if Instant::now() >= deadline {
        return Err("deadline_exceeded");
    }
    let as_json = to_json(&canon);
    let schema = instance::validate_metered(&op.input, &as_json, &mut meter);
    drop(as_json);
    match schema {
        Ok(()) => Ok(canon),
        Err(instance::Error::Stopped(stop)) => Err(stop_code_input(stop)),
        Err(instance::Error::Invalid(_)) => Err("invalid_argument"),
    }
}

/// Validate raw JSON bytes against `op`'s strict ingress rules, numeric
/// grammar, and JSON Schema.
pub fn validate_operation_input(
    op: &Operation,
    raw_args_json: &[u8],
    deadline: Instant,
) -> Result<Canon, &'static str> {
    let raw = parse(raw_args_json).map_err(|e| e.code)?;
    validate_parsed_input(op, &raw, deadline)
}

/// Convert a [`Raw`] value to a `serde_json::Value` (only for control/protocol
/// fields after raw-ingress checks; never use to lose raw numeric spellings on
/// operation arguments).
pub fn raw_to_json(raw: &Raw) -> Result<Value, &'static str> {
    Ok(match raw {
        Raw::Null => Value::Null,
        Raw::Bool(b) => Value::Bool(*b),
        Raw::Num(s) => {
            let n: serde_json::Number = serde_json::from_str(s).map_err(|_| "malformed_json")?;
            Value::Number(n)
        }
        Raw::Str(s) => Value::String(s.clone()),
        Raw::Arr(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(raw_to_json(item)?);
            }
            Value::Array(out)
        }
        Raw::Obj(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), raw_to_json(v)?);
            }
            Value::Object(out)
        }
    })
}

/// Iterative depth check (no recursion over untrusted handler output).
pub fn depth_within(v: &Value, max: usize) -> bool {
    enum It<'a> {
        Arr(std::slice::Iter<'a, Value>),
        Obj(serde_json::map::Values<'a>),
    }
    fn open(x: &Value) -> Option<It<'_>> {
        match x {
            Value::Array(a) => Some(It::Arr(a.iter())),
            Value::Object(o) => Some(It::Obj(o.values())),
            _ => None,
        }
    }
    if max == 0 {
        return false;
    }
    let mut stack: Vec<It<'_>> = Vec::with_capacity(max.min(MAX_RESULT_DEPTH));
    stack.extend(open(v));
    while let Some(top) = stack.last_mut() {
        let next = match top {
            It::Arr(i) => i.next(),
            It::Obj(i) => i.next(),
        };
        match next {
            None => {
                stack.pop();
            }
            Some(_) if stack.len() + 1 > max => return false,
            Some(x) => stack.extend(open(x)),
        }
    }
    true
}

/// Count serialized UTF-8 JSON bytes of `v` without allocating, stopping early
/// once `cap` is exceeded.
pub fn encoded_size(v: &Value, cap: u64) -> Result<u64, u64> {
    struct Counter {
        n: u64,
        cap: u64,
    }
    impl Write for Counter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.n = self.n.saturating_add(buf.len() as u64);
            if self.n > self.cap {
                return Err(io::Error::other("cap"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut c = Counter { n: 0, cap };
    match serde_json::to_writer(&mut c, v) {
        Ok(()) => Ok(c.n),
        Err(_) => Err(c.n),
    }
}

fn grammar_ok(g: &Grammar, x: &Value) -> bool {
    match g {
        Grammar::Int53 => x.is_null() || x.as_i64().is_some_and(|i| i.unsigned_abs() < (1 << 53)),
        Grammar::DecimalString => match x {
            Value::Null => true,
            Value::String(s) => is_decimal(s),
            _ => false,
        },
        Grammar::IdString => x.is_null() || x.as_str().is_some_and(|s| s.len() <= 128),
        Grammar::ProtocolNumber => false,
    }
}

fn output_grammar_ok(
    v: &Value,
    numeric: &[(Vec<Pat>, Grammar)],
    meter: &mut Meter,
) -> Result<bool, Stop> {
    fn walk(x: &Value, m: &mut Matcher<'_>, meter: &mut Meter) -> Result<bool, Stop> {
        meter.charge(1)?;
        if let Some(g) = m.declared(meter)? {
            return Ok(grammar_ok(&g, x));
        }
        match x {
            Value::Number(_) => Ok(false),
            Value::Array(a) => {
                for y in a {
                    m.push(Seg::Item, meter)?;
                    let ok = walk(y, m, meter);
                    m.pop();
                    if !ok? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Value::Object(o) => {
                for (k, y) in o {
                    m.push(Seg::Key(k), meter)?;
                    let ok = walk(y, m, meter);
                    m.pop();
                    if !ok? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(true),
        }
    }
    walk(v, &mut Matcher::new(numeric), meter)
}

/// Validate a direct-read handler's [`Output`] against deadline, row/byte
/// budgets, nesting depth, encoded size, numeric output grammar, and output
/// JSON Schema before releasing it to the caller.
pub fn validate_operation_output(
    op: &Operation,
    out: &Output,
    max_rows: u64,
    max_bytes: u64,
    deadline: Instant,
) -> Result<u64, &'static str> {
    if Instant::now() >= deadline {
        return Err("deadline_exceeded");
    }
    if out.rows > max_rows || out.bytes_read > max_bytes {
        return Err("budget_exhausted");
    }
    if !depth_within(&out.value, MAX_RESULT_DEPTH) {
        return Err("backend_error");
    }
    let encoded = encoded_size(&out.value, max_bytes).map_err(|_| "result_too_large")?;
    let mut meter = Meter::new(MAX_OUTPUT_WORK, Some(deadline));
    let output_numeric = patterns(&op.numeric, "/output");
    let grammar_valid =
        output_grammar_ok(&out.value, &output_numeric, &mut meter).map_err(stop_code_output)?;
    if !grammar_valid {
        return Err("backend_error");
    }
    match instance::validate_metered(&op.output, &out.value, &mut meter) {
        Ok(()) => {}
        Err(instance::Error::Stopped(stop)) => return Err(stop_code_output(stop)),
        Err(instance::Error::Invalid(_)) => return Err("backend_error"),
    }
    if Instant::now() >= deadline {
        return Err("deadline_exceeded");
    }
    Ok(encoded.max(out.bytes_read))
}

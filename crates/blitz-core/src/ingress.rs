//! Raw-ingress validation (spec/digest/v1.md): a strict JSON parser that keeps
//! number literals, rejects duplicate keys, lone surrogates, non-JSON
//! constants and excessive depth, then applies per-field numeric grammar.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

pub const MAX_BYTES: usize = 1 << 20;
pub const MAX_DEPTH: usize = 64;
const INT53: u64 = (1 << 53) - 1;

/// Parsed JSON with number literals preserved.
#[derive(Debug, Clone, PartialEq)]
pub enum Raw {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Raw>),
    Obj(BTreeMap<String, Raw>),
}

/// Canonical arguments after grammar application: integers are `Int`.
#[derive(Debug, Clone, PartialEq)]
pub enum Canon {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Arr(Vec<Canon>),
    Obj(BTreeMap<String, Canon>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reject {
    pub code: &'static str,
    pub path: String,
}

fn reject<T>(code: &'static str, path: impl Into<String>) -> Result<T, Reject> {
    Err(Reject {
        code,
        path: path.into(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grammar {
    Int53,
    DecimalString,
    IdString,
    ProtocolNumber,
}

impl Grammar {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "int53" => Self::Int53,
            "decimal_string" => Self::DecimalString,
            "id_string" => Self::IdString,
            "protocol_number" => Self::ProtocolNumber,
            _ => return None,
        })
    }
}

/// Validate raw `arguments` bytes against a numeric grammar map whose keys are
/// pointers under `/input` (`*` matches any array index).
pub fn ingest(raw: &[u8], numeric: &BTreeMap<String, Grammar>) -> Result<Canon, Reject> {
    let value = parse(raw)?;
    if !matches!(value, Raw::Obj(_)) {
        return reject("arguments_not_object", "");
    }
    let mut segs = root_segs("/input");
    apply(&value, &mut segs, numeric)
}

/// Strictly parse raw bytes once (size, UTF-8, duplicate keys, surrogates,
/// depth, non-JSON constants) keeping number literals.
pub fn parse(raw: &[u8]) -> Result<Raw, Reject> {
    if raw.len() > MAX_BYTES {
        return reject("too_large", "");
    }
    let text = std::str::from_utf8(raw).or_else(|_| reject("invalid_utf8", ""))?;
    let mut p = Parser {
        s: text.as_bytes(),
        i: 0,
    };
    p.ws();
    let value = p.value(1)?;
    p.ws();
    if p.i != p.s.len() {
        return reject("malformed_json", "");
    }
    Ok(value)
}

/// Apply a numeric grammar map to an already parsed tree rooted at `root`.
pub fn apply_grammar(
    value: &Raw,
    root: &str,
    numeric: &BTreeMap<String, Grammar>,
) -> Result<Canon, Reject> {
    let mut segs = root_segs(root);
    apply(value, &mut segs, numeric)
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, lit: &[u8]) -> bool {
        if self.s[self.i..].starts_with(lit) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Result<Raw, Reject> {
        if depth > MAX_DEPTH {
            return reject("too_deep", "");
        }
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => self.string().map(Raw::Str),
            Some(b't') if self.eat(b"true") => Ok(Raw::Bool(true)),
            Some(b'f') if self.eat(b"false") => Ok(Raw::Bool(false)),
            Some(b'n') if self.eat(b"null") => Ok(Raw::Null),
            Some(b'N' | b'I') => reject("non_json_constant", ""),
            Some(b'-') if self.s[self.i..].starts_with(b"-Infinity") => {
                reject("non_json_constant", "")
            }
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => reject("malformed_json", ""),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Raw, Reject> {
        self.i += 1;
        let mut map = BTreeMap::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(Raw::Obj(map));
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                return reject("malformed_json", "");
            }
            let key = self.string()?;
            self.ws();
            if self.peek() != Some(b':') {
                return reject("malformed_json", "");
            }
            self.i += 1;
            self.ws();
            let v = self.value(depth + 1)?;
            if map.insert(key, v).is_some() {
                return reject("duplicate_key", "");
            }
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Raw::Obj(map));
                }
                _ => return reject("malformed_json", ""),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Raw, Reject> {
        self.i += 1;
        let mut items = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(Raw::Arr(items));
        }
        loop {
            self.ws();
            items.push(self.value(depth + 1)?);
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(Raw::Arr(items));
                }
                _ => return reject("malformed_json", ""),
            }
        }
    }

    fn number(&mut self) -> Result<Raw, Reject> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        let digits = |p: &mut Self| {
            let s = p.i;
            while matches!(p.peek(), Some(b'0'..=b'9')) {
                p.i += 1;
            }
            p.i > s
        };
        if !digits(self) {
            return reject("malformed_json", "");
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if !digits(self) {
                return reject("malformed_json", "");
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !digits(self) {
                return reject("malformed_json", "");
            }
        }
        let token = std::str::from_utf8(&self.s[start..self.i]).unwrap_or_default();
        // Leading zeros (e.g. "01") are not valid JSON.
        let unsigned = token.trim_start_matches('-');
        if unsigned.len() > 1
            && unsigned.starts_with('0')
            && unsigned.as_bytes()[1].is_ascii_digit()
        {
            return reject("malformed_json", "");
        }
        Ok(Raw::Num(token.to_owned()))
    }

    fn hex4(&mut self) -> Result<u32, Reject> {
        let h = self.s.get(self.i..self.i + 4).ok_or(Reject {
            code: "malformed_json",
            path: String::new(),
        })?;
        if !h.iter().all(u8::is_ascii_hexdigit) {
            return reject("malformed_json", "");
        }
        let v =
            u32::from_str_radix(std::str::from_utf8(h).unwrap_or("x"), 16).map_err(|_| Reject {
                code: "malformed_json",
                path: String::new(),
            })?;
        self.i += 4;
        Ok(v)
    }

    fn string(&mut self) -> Result<String, Reject> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let Some(b) = self.peek() else {
                return reject("malformed_json", "");
            };
            match b {
                b'"' => {
                    self.i += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.i += 1;
                    let Some(e) = self.peek() else {
                        return reject("malformed_json", "");
                    };
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let cp = if (0xD800..0xDC00).contains(&hi) {
                                if !self.eat(b"\\u") {
                                    return reject("lone_surrogate", "");
                                }
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return reject("lone_surrogate", "");
                                }
                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                            } else if (0xDC00..0xE000).contains(&hi) {
                                return reject("lone_surrogate", "");
                            } else {
                                hi
                            };
                            out.push(char::from_u32(cp).ok_or(Reject {
                                code: "lone_surrogate",
                                path: String::new(),
                            })?);
                        }
                        _ => return reject("malformed_json", ""),
                    }
                }
                0x00..=0x1F => return reject("malformed_json", ""),
                _ => {
                    // Copy one UTF-8 scalar (input is valid UTF-8).
                    let len = match b {
                        0x00..=0x7F => 1,
                        0xC0..=0xDF => 2,
                        0xE0..=0xEF => 3,
                        _ => 4,
                    };
                    out.push_str(
                        std::str::from_utf8(&self.s[self.i..self.i + len]).unwrap_or_default(),
                    );
                    self.i += len;
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Seg {
    Key(String),
    Index(usize),
}

fn esc(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn unesc(segment: &str) -> String {
    segment.replace("~1", "/").replace("~0", "~")
}

fn root_segs(root: &str) -> Vec<Seg> {
    if root.is_empty() {
        return Vec::new();
    }
    root.split('/')
        .skip(1)
        .map(|s| Seg::Key(unesc(s)))
        .collect()
}

fn render_path(segs: &[Seg]) -> String {
    let mut out = String::new();
    for seg in segs {
        out.push('/');
        match seg {
            Seg::Key(k) => out.push_str(&esc(k)),
            Seg::Index(i) => out.push_str(&i.to_string()),
        }
    }
    out
}

/// Match a manifest numeric pointer against typed path segments: `*` matches
/// array indices only, never an object key (even a numeric-looking key or `*`).
fn grammar_at(numeric: &BTreeMap<String, Grammar>, segs: &[Seg]) -> Option<Grammar> {
    numeric.iter().find_map(|(pattern, g)| {
        let want: Vec<&str> = if pattern.is_empty() {
            Vec::new()
        } else {
            pattern.split('/').skip(1).collect()
        };
        (want.len() == segs.len()
            && want.iter().zip(segs).all(|(w, h)| match h {
                Seg::Index(_) => *w == "*",
                Seg::Key(k) => *w != "*" && unesc(w) == *k,
            }))
        .then_some(*g)
    })
}

fn is_int_token(t: &str) -> bool {
    let u = t.strip_prefix('-').unwrap_or(t);
    !u.is_empty() && u.bytes().all(|b| b.is_ascii_digit()) && (u == "0" || !u.starts_with('0'))
}

fn is_decimal(s: &str) -> bool {
    let u = s.strip_prefix('-').unwrap_or(s);
    if u.starts_with('-') {
        return false;
    }
    let (int, frac) = match u.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (u, None),
    };
    is_int_token(int) && frac.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
}

fn apply(
    v: &Raw,
    segs: &mut Vec<Seg>,
    numeric: &BTreeMap<String, Grammar>,
) -> Result<Canon, Reject> {
    if matches!(v, Raw::Bool(_) | Raw::Arr(_) | Raw::Obj(_)) && grammar_at(numeric, segs).is_some()
    {
        return reject("invalid_argument", render_path(segs));
    }
    Ok(match v {
        Raw::Null => Canon::Null,
        Raw::Bool(b) => Canon::Bool(*b),
        Raw::Num(token) => match grammar_at(numeric, segs) {
            None => return reject("undeclared_number", render_path(segs)),
            Some(Grammar::DecimalString | Grammar::IdString) => {
                return reject("number_for_string_field", render_path(segs));
            }
            Some(Grammar::ProtocolNumber) => {
                return reject("protocol_number_not_digestible", render_path(segs));
            }
            Some(Grammar::Int53) => {
                if !is_int_token(token) {
                    return reject("not_int53", render_path(segs));
                }
                if token == "-0" {
                    return reject("negative_zero", render_path(segs));
                }
                let magnitude: u64 = token.trim_start_matches('-').parse().unwrap_or(u64::MAX);
                if magnitude > INT53 {
                    return reject("int53_out_of_range", render_path(segs));
                }
                Canon::Int(token.parse().unwrap_or_default())
            }
        },
        Raw::Str(s) => {
            match grammar_at(numeric, segs) {
                Some(Grammar::DecimalString) if !is_decimal(s) => {
                    return reject("not_decimal_string", render_path(segs));
                }
                Some(Grammar::IdString) if s.len() > 128 => {
                    return reject("id_too_long", render_path(segs));
                }
                Some(Grammar::Int53) => {
                    return reject("string_for_number_field", render_path(segs));
                }
                _ => {}
            }
            Canon::Str(s.clone())
        }
        Raw::Arr(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, x) in items.iter().enumerate() {
                segs.push(Seg::Index(i));
                let item = apply(x, segs, numeric);
                segs.pop();
                out.push(item?);
            }
            Canon::Arr(out)
        }
        Raw::Obj(map) => {
            let mut out = BTreeMap::new();
            for (k, x) in map {
                segs.push(Seg::Key(k.clone()));
                let item = apply(x, segs, numeric);
                segs.pop();
                out.insert(k.clone(), item?);
            }
            Canon::Obj(out)
        }
    })
}

/// RFC 8785 serialization of canonical arguments.
pub fn jcs(v: &Canon) -> String {
    let mut out = String::new();
    write(v, &mut out);
    out
}

fn write(v: &Canon, out: &mut String) {
    match v {
        Canon::Null => out.push_str("null"),
        Canon::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Canon::Int(n) => out.push_str(&n.to_string()),
        Canon::Str(s) => string(s, out),
        Canon::Arr(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(x, out);
            }
            out.push(']');
        }
        Canon::Obj(o) => {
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
    }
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

/// `sha256:<hex>` digest over the versioned digest input.
pub fn digest(operation: &str, arguments: &Canon) -> String {
    let body = format!(
        "{{\"arguments\":{},\"operation\":{},\"v\":1}}",
        jcs(arguments),
        {
            let mut s = String::new();
            string(operation, &mut s);
            s
        }
    );
    let hash = Sha256::digest(body.as_bytes());
    format!(
        "sha256:{}",
        hash.iter().map(|b| format!("{b:02x}")).collect::<String>()
    )
}

/// Convert canonical arguments to a `serde_json::Value` (integers stay exact).
pub fn to_json(v: &Canon) -> serde_json::Value {
    match v {
        Canon::Null => serde_json::Value::Null,
        Canon::Bool(b) => serde_json::Value::Bool(*b),
        Canon::Int(n) => serde_json::Value::from(*n),
        Canon::Str(s) => serde_json::Value::String(s.clone()),
        Canon::Arr(a) => serde_json::Value::Array(a.iter().map(to_json).collect()),
        Canon::Obj(o) => {
            serde_json::Value::Object(o.iter().map(|(k, x)| (k.clone(), to_json(x))).collect())
        }
    }
}

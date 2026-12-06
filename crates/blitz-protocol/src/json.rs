//! Deterministic JSON and data-minimal serialization errors.

use crate::{Error, MAX_SAFE_INTEGER, Result};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Number, Value};
use std::fmt;

fn write_value(value: &Value, out: &mut Vec<u8>, strict: bool, depth: usize) -> Result<()> {
    if depth > 128 {
        return Err(Error::new("json_depth"));
    }
    match value {
        Value::Object(map) => {
            out.push(b'{');
            let mut pairs: Vec<_> = map.iter().collect();
            pairs.sort_unstable_by_key(|(a, _)| *a);
            for (index, (key, value)) in pairs.into_iter().enumerate() {
                if strict && !key.is_ascii() {
                    return Err(Error::new("non_ascii_key"));
                }
                if index > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut *out, key).map_err(|_| Error::new("serialization"))?;
                out.push(b':');
                write_value(value, out, strict, depth + 1)?;
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_value(item, out, strict, depth + 1)?;
            }
            out.push(b']');
        }
        Value::Number(number) if strict && !safe_number(number) => {
            return Err(Error::new("non_canonical_number"));
        }
        _ => serde_json::to_writer(out, value).map_err(|_| Error::new("serialization"))?,
    }
    Ok(())
}

fn safe_number(number: &Number) -> bool {
    number
        .as_i64()
        .is_some_and(|n| n.unsigned_abs() <= MAX_SAFE_INTEGER)
}

/// Serialize the exact blitz-conformance-json-v1 subset (ASCII keys, int53,
/// UTF-8 scalar values and recursively sorted keys).
///
/// # Errors
/// Rejects unsupported numbers, non-ASCII keys and excessive nesting.
pub fn canonical_json(value: &Value) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    write_value(value, &mut output, true, 0)?;
    Ok(output)
}

/// Deterministic compact JSON for general application data, including floats.
/// For conformance-subset values this produces the same bytes as
/// [`canonical_json`].
///
/// # Errors
/// Rejects excessive nesting or serialization failure.
pub fn compact_json(value: &Value) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    write_value(value, &mut output, false, 0)?;
    Ok(output)
}

/// Serialize an SDK/application value, without including it in diagnostics.
///
/// # Errors
/// Returns an error if serialization fails.
pub fn to_json(value: &impl Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(|_| Error::new("serialization"))
}

/// Decode a typed SDK/application value, without including it in diagnostics.
///
/// # Errors
/// Returns an error if deserialization fails.
pub fn from_json<T: de::DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| Error::new("invalid_data"))
}

struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueVisitor)
    }
}

struct UniqueVisitor;

impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = Unique;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON with unique object keys")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> std::result::Result<Unique, E> {
        Ok(Unique(Value::Bool(value)))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> std::result::Result<Unique, E> {
        Ok(Unique(value.into()))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> std::result::Result<Unique, E> {
        Ok(Unique(value.into()))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> std::result::Result<Unique, E> {
        Number::from_f64(value)
            .map(|n| Unique(Value::Number(n)))
            .ok_or_else(|| E::custom("non-finite number"))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<Unique, E> {
        Ok(Unique(Value::String(value.into())))
    }

    fn visit_unit<E: de::Error>(self) -> std::result::Result<Unique, E> {
        Ok(Unique(Value::Null))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Unique, A::Error> {
        let mut items = Vec::new();
        while let Some(Unique(value)) = seq.next_element()? {
            items.push(value);
        }
        Ok(Unique(Value::Array(items)))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> std::result::Result<Unique, A::Error> {
        let mut map = Map::new();
        while let Some((key, Unique(value))) = access.next_entry::<String, Unique>()? {
            if map.insert(key, value).is_some() {
                return Err(de::Error::custom("duplicate JSON key"));
            }
        }
        Ok(Unique(Value::Object(map)))
    }
}

/// Parse a bounded JSON document with duplicate member-name rejection.
///
/// # Errors
/// Rejects invalid JSON, duplicate keys or inputs exceeding `max_bytes`.
pub fn parse_json(bytes: &[u8], max_bytes: usize) -> Result<Value> {
    if bytes.len() > max_bytes {
        return Err(Error::new("size_limit"));
    }
    serde_json::from_slice::<Unique>(bytes)
        .map(|unique| unique.0)
        .map_err(|_| Error::new("invalid_json"))
}

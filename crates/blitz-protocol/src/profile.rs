//! Offline Draft 2020-12 validation of the shipped Blitz profile.
//!
//! Schemas are packaged with the crate to avoid network retrieval and
//! repository-relative runtime paths. Tests require byte equality with spec/.

use crate::{Error, Result};
use jsonschema::{Retrieve, Uri, Validator};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

const BASE: &str = "https://blitz.example/spec/";

macro_rules! schema {
    ($name:literal) => {
        ($name, include_str!(concat!("../profiles/", $name)))
    };
}

const STABLE: &[(&str, &str)] = &[
    schema!("2026-07-28/core.schema.json"),
    schema!("2026-07-28/skills.schema.json"),
    schema!("2026-07-28/discovery.schema.json"),
    schema!("2026-07-28/mrtr.schema.json"),
    schema!("2026-07-28/tasks.schema.json"),
    schema!("2026-07-28/observability.schema.json"),
    schema!("2026-07-28/ui.schema.json"),
    schema!("2026-07-28/security.schema.json"),
];

#[cfg(feature = "experimental-2027-03-30")]
const PREVIEW: &[(&str, &str)] = &[
    // Draft-03 CIMD inherits the released draft-00 shape from STABLE.
    schema!("experimental/2027-03-30/core.schema.json"),
    schema!("experimental/2027-03-30/files.schema.json"),
    schema!("experimental/2027-03-30/interceptors.schema.json"),
    schema!("experimental/2027-03-30/events.schema.json"),
    schema!("experimental/2027-03-30/variants.schema.json"),
    schema!("experimental/2027-03-30/filesystems.schema.json"),
];

struct NoFetch;

impl Retrieve for NoFetch {
    fn retrieve(
        &self,
        _: &Uri<String>,
    ) -> std::result::Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err("external schema retrieval is disabled".into())
    }
}

type Validators = Mutex<HashMap<String, Arc<Validator>>>;

fn compile(reference: &str, documents: &[&[(&str, &str)]]) -> Result<Validator> {
    let mut registry = jsonschema::Registry::new();
    for &(path, text) in documents.iter().copied().flatten() {
        let schema: Value = serde_json::from_str(text).map_err(|_| Error::new("invalid_schema"))?;
        registry = registry
            .add(format!("{BASE}{path}"), schema)
            .map_err(|_| Error::new("invalid_schema"))?;
    }
    let registry = registry
        .prepare()
        .map_err(|_| Error::new("invalid_schema"))?;
    jsonschema::draft202012::options()
        .should_validate_formats(true)
        .with_registry(&registry)
        .with_retriever(NoFetch)
        .build(&json!({"$ref": format!("{BASE}{reference}")}))
        .map_err(|_| Error::new("invalid_schema"))
}

fn cached_validate(
    reference: &str,
    value: &Value,
    documents: &[&[(&str, &str)]],
    validators: &OnceLock<Validators>,
) -> Result<()> {
    let (path, fragment) = reference.split_once('#').unwrap_or((reference, ""));
    let Some((_, text)) = documents
        .iter()
        .copied()
        .flatten()
        .find(|(name, _)| *name == path)
    else {
        return Err(Error::new("unknown_schema"));
    };
    let mut cache = validators
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| Error::new("storage"))?;
    let validator = if let Some(existing) = cache.get(reference) {
        Arc::clone(existing)
    } else {
        // Limit the cache key space to actual named definitions and document roots.
        if !fragment.is_empty() {
            let Some(name) = fragment.strip_prefix("/$defs/") else {
                return Err(Error::new("unknown_schema"));
            };
            let document: Value =
                serde_json::from_str(text).map_err(|_| Error::new("invalid_schema"))?;
            if document["$defs"].get(name).is_none() {
                return Err(Error::new("unknown_schema"));
            }
        }
        let compiled = Arc::new(compile(reference, documents)?);
        cache.insert(reference.into(), Arc::clone(&compiled));
        compiled
    };
    drop(cache);
    if validator.is_valid(value) {
        Ok(())
    } else {
        Err(Error::new("invalid_data"))
    }
}

/// Validate against a released profile document or named definition (for
/// example 2026-07-28/core.schema.json#/$defs/CallToolResult).
///
/// # Errors
/// Rejects unknown/preview schemas and invalid instances.
pub fn validate(reference: &str, instance: &Value) -> Result<()> {
    static CACHE: OnceLock<Validators> = OnceLock::new();
    cached_validate(reference, instance, &[STABLE], &CACHE)
}

/// Validate an instance against a released module's named definition.
///
/// # Errors
/// Rejects unknown definitions and invalid instances.
pub fn check(module: &str, definition: &str, instance: &Value) -> Result<()> {
    validate(
        &format!(
            "{}/{module}.schema.json#/$defs/{definition}",
            crate::VERSION
        ),
        instance,
    )
}

#[cfg(feature = "experimental-2027-03-30")]
pub(crate) fn validate_preview(reference: &str, instance: &Value) -> Result<()> {
    static CACHE: OnceLock<Validators> = OnceLock::new();
    cached_validate(reference, instance, &[STABLE, PREVIEW], &CACHE)
}

/// Compile a self-contained application JSON Schema under Draft 2020-12.
/// Only document-local JSON Pointer references are accepted by this profile.
///
/// # Errors
/// Rejects invalid schemas or external/unresolvable references.
pub fn application_schema(schema: &Value) -> Result<Validator> {
    fn local_references(node: &Value, root: &Value) -> bool {
        match node {
            Value::Object(object) => object.iter().all(|(key, value)| {
                if key == "$ref" || key == "$dynamicRef" {
                    return value
                        .as_str()
                        .and_then(|s| s.strip_prefix('#'))
                        .is_some_and(|p| p.starts_with('/') && root.pointer(p).is_some());
                }
                local_references(value, root)
            }),
            Value::Array(array) => array.iter().all(|value| local_references(value, root)),
            _ => true,
        }
    }
    if !local_references(schema, schema) || !jsonschema::draft202012::meta::is_valid(schema) {
        return Err(Error::new("invalid_schema"));
    }
    jsonschema::draft202012::options()
        .should_validate_formats(true)
        .with_retriever(NoFetch)
        .build(schema)
        .map_err(|_| Error::new("invalid_schema"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_profiles_match_contract() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec");
        for &(path, bytes) in STABLE {
            assert_eq!(bytes, std::fs::read_to_string(root.join(path)).unwrap());
        }
        #[cfg(feature = "experimental-2027-03-30")]
        for &(path, bytes) in PREVIEW {
            assert_eq!(bytes, std::fs::read_to_string(root.join(path)).unwrap());
        }
    }

    #[test]
    fn schemas_never_fetch() {
        assert!(application_schema(&json!({"$ref":"https://example.org/schema"})).is_err());
    }
}

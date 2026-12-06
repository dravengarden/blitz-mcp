use blitz_protocol::{
    Error, ResourceUri, Result, Sha256Digest, SkillUri, compact_json, decode_contents, from_json,
    profile, safe_relative, to_json,
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use rmcp::model::{Skill, SkillFrontmatter, SkillResource, SkillResources};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Maximum number of files in a static skill, including SKILL.md.
pub const MAX_SKILL_FILES: usize = 512;
/// Maximum total raw-byte size of a static skill.
pub const MAX_SKILL_BYTES: usize = 16 * 1024 * 1024;

const PATH_ESCAPES: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~')
    .remove(b'/');

pub(crate) fn skill_file_uri(skill_path: &str, relative: &str) -> Result<String> {
    if !safe_relative(skill_path) || !safe_relative(relative) {
        return Err(Error::new("invalid_skill"));
    }
    let uri = format!(
        "skill://{}",
        utf8_percent_encode(&format!("{skill_path}/{relative}"), PATH_ESCAPES)
    );
    ResourceUri::new(uri.clone())?;
    Ok(uri)
}

pub(crate) fn root(uri: &str) -> &str {
    uri.rsplit_once('/').map_or("", |(root, _)| root)
}

pub(crate) fn within(root: &str, uri: &str) -> bool {
    ResourceUri::new(uri).is_ok()
        && !uri.contains(['?', '#'])
        && uri
            .strip_prefix(root)
            .and_then(|suffix| suffix.strip_prefix('/'))
            .and_then(|path| percent_decode_str(path).decode_utf8().ok())
            .is_some_and(|path| safe_relative(&path))
}

fn yaml_json(yaml: yaml_serde::Value, depth: usize) -> Result<Value> {
    use yaml_serde::Value as Y;
    if depth > 64 {
        return Err(Error::new("invalid_frontmatter"));
    }
    match yaml {
        Y::Null => Ok(Value::Null),
        Y::Bool(b) => Ok(Value::Bool(b)),
        Y::String(s) => Ok(Value::String(s)),
        Y::Number(n) if n.as_f64().is_some_and(f64::is_finite) => to_json(&n),
        Y::Sequence(seq) => seq
            .into_iter()
            .map(|v| yaml_json(v, depth + 1))
            .collect::<Result<Vec<_>>>()
            .map(Value::Array),
        Y::Mapping(map) => {
            let mut object = Map::new();
            for (key, value) in map {
                let Y::String(key) = key else {
                    return Err(Error::new("invalid_frontmatter"));
                };
                if object.insert(key, yaml_json(value, depth + 1)?).is_some() {
                    return Err(Error::new("invalid_frontmatter"));
                }
            }
            Ok(Value::Object(object))
        }
        _ => Err(Error::new("invalid_frontmatter")),
    }
}

/// Parse JSON-compatible YAML frontmatter, requiring the name to agree
/// with the skill's containing directory. Preserve every metadata field.
///
/// # Errors
/// Rejects missing/unclosed frontmatter, invalid UTF-8, duplicate/non-string
/// YAML keys, invalid metadata, and mismatched skill names.
pub fn parse_frontmatter(raw: &[u8], directory: &str) -> Result<SkillFrontmatter> {
    let parse = || -> Result<SkillFrontmatter> {
        if raw.len() > MAX_SKILL_BYTES {
            return Err(Error::new("invalid_frontmatter"));
        }
        let text = std::str::from_utf8(raw).map_err(|_| Error::new("invalid_frontmatter"))?;
        let mut lines = text.lines();
        if lines.next() != Some("---") {
            return Err(Error::new("invalid_frontmatter"));
        }
        let mut yaml = String::new();
        for line in lines {
            if line == "---" {
                let parsed = yaml_serde::from_str::<yaml_serde::Value>(&yaml)
                    .map_err(|_| Error::new("invalid_frontmatter"))?;
                let value = yaml_json(parsed, 0)?;
                profile::check("skills", "Frontmatter", &value)?;
                let frontmatter: SkillFrontmatter = from_json(value)?;
                if frontmatter.name != directory {
                    return Err(Error::new("invalid_frontmatter"));
                }
                return Ok(frontmatter);
            }
            yaml.push_str(line);
            yaml.push('\n');
        }
        Err(Error::new("invalid_frontmatter"))
    };
    parse().map_err(|_| Error::new("invalid_frontmatter"))
}

/// Build a complete raw-byte manifest from relative file paths. The output
/// uses canonical URI order, independent of the input iteration order.
///
/// # Errors
/// Rejects unsafe paths, missing SKILL.md, invalid YAML and exceeded limits.
pub fn manifest(skill_path: &str, files: &BTreeMap<String, Vec<u8>>) -> Result<Skill> {
    if !safe_relative(skill_path) || files.len() > MAX_SKILL_FILES {
        return Err(Error::new("invalid_skill"));
    }
    let end = skill_path
        .rsplit('/')
        .next()
        .ok_or(Error::new("invalid_skill"))?;
    let raw = files.get("SKILL.md").ok_or(Error::new("invalid_skill"))?;
    let frontmatter = parse_frontmatter(raw, end).map_err(|_| Error::new("invalid_skill"))?;
    let mut resources = Vec::with_capacity(files.len());
    let mut total = 0usize;
    for (path, bytes) in files {
        total = total.saturating_add(bytes.len());
        if total > MAX_SKILL_BYTES {
            return Err(Error::new("invalid_skill"));
        }
        let uri = skill_file_uri(skill_path, path)?;
        resources.push(SkillResource::new(
            uri,
            Sha256Digest::of(bytes).into_string(),
            bytes.len() as u64,
        ));
    }
    resources.sort_unstable_by(|a, b| a.uri.cmp(&b.uri));
    let skill = Skill::new(
        skill_file_uri(skill_path, "SKILL.md")?,
        frontmatter,
        SkillResources::Files(resources),
    );
    validate_manifest(&skill).map_err(|_| Error::new("invalid_skill"))?;
    Ok(skill)
}

/// Validate a received skill entry before any content is fetched.
///
/// # Errors
/// Rejects invalid frontmatter/URIs, missing entrypoints, duplicates, unsafe
/// paths and manifest bounds. Dynamic entries are valid but not content-bound.
pub fn validate_manifest(skill: &Skill) -> Result<()> {
    let invalid = Error::new("invalid_manifest");
    profile::check("skills", "Skill", &to_json(skill)?).map_err(|_| invalid)?;
    SkillUri::new(skill.uri.clone()).map_err(|_| invalid)?;
    let root = root(&skill.uri);
    let name = root.rsplit('/').next().ok_or(invalid)?;
    if percent_decode_str(name).decode_utf8().ok().as_deref() != Some(skill.name()) {
        return Err(invalid);
    }
    match &skill.resources {
        SkillResources::Dynamic => Ok(()),
        SkillResources::Files(files) => {
            let mut seen = BTreeSet::new();
            let mut total = 0u64;
            for file in files {
                total = total.saturating_add(file.size);
                if total > MAX_SKILL_BYTES as u64
                    || !within(root, &file.uri)
                    || !seen.insert(file.uri.as_str())
                    || Sha256Digest::new(&file.digest).is_err()
                {
                    return Err(invalid);
                }
            }
            if !seen.contains(skill.uri.as_str()) {
                return Err(invalid);
            }
            Ok(())
        }
        _ => Err(invalid),
    }
}

/// Verify a file against a held manifest, including frontmatter agreement
/// for SKILL.md. The verified raw bytes are returned for use by the client.
///
/// # Errors
/// Rejects invalid/dynamic manifests, unlisted files, malformed contents and
/// any digest, size or frontmatter mismatch.
pub fn verify_file(skill: &Skill, uri: &str, contents: &Value) -> Result<Vec<u8>> {
    validate_manifest(skill)?;
    let SkillResources::Files(files) = &skill.resources else {
        return Err(Error::new("not_content_bound"));
    };
    let expected = files
        .iter()
        .find(|file| file.uri == uri)
        .ok_or(Error::new("unlisted_file"))?;
    if contents.get("uri").is_some_and(|value| value != uri) {
        return Err(Error::new("invalid_contents"));
    }
    let bytes = decode_contents(contents, MAX_SKILL_BYTES).map_err(|error| {
        if error.reason() == "size_limit" {
            Error::new("digest_mismatch")
        } else {
            Error::new("invalid_contents")
        }
    })?;
    verify_bytes(skill, expected, &bytes)?;
    Ok(bytes)
}

pub(crate) fn verify_bytes(skill: &Skill, expected: &SkillResource, bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 != expected.size || Sha256Digest::of(bytes).as_str() != expected.digest {
        return Err(Error::new("digest_mismatch"));
    }
    if expected.uri == skill.uri {
        let frontmatter =
            parse_frontmatter(bytes, skill.name()).map_err(|_| Error::new("invalid_contents"))?;
        if frontmatter != skill.frontmatter {
            return Err(Error::new("frontmatter_mismatch"));
        }
    }
    Ok(())
}

fn approval_binding(skill: &Skill) -> Result<Vec<u8>> {
    validate_manifest(skill)?;
    let SkillResources::Files(files) = &skill.resources else {
        return Err(Error::new("not_content_bound"));
    };
    let mut files = files.clone();
    files.sort_unstable_by(|a, b| a.uri.cmp(&b.uri));
    // Approval covers the origin, entry URI, all frontmatter, and every
    // raw-byte digest/size; additional result metadata is not approval state.
    compact_json(
        &serde_json::json!({"uri":skill.uri,"frontmatter":skill.frontmatter,"resources":files}),
    )
}

/// Whether an existing content-bound approval still applies after refresh.
/// A change of origin, manifest bytes or frontmatter invalidates approval.
#[must_use]
pub fn approval_matches(
    approved_origin: &str,
    approved: &Skill,
    current_origin: &str,
    current: &Skill,
) -> bool {
    approved_origin == current_origin
        && !approved_origin.is_empty()
        && approval_binding(approved)
            .is_ok_and(|old| approval_binding(current).is_ok_and(|new| new == old))
}

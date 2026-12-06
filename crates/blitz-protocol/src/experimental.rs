//! Explicitly opted-in 2027-03-30 draft adapters.
//!
//! These are projections of evolving proposals, not released interoperability
//! guarantees. The stable entrypoints do not consult this module. Application
//! code owns actual uploads, interceptor execution and filesystem mutation.

use crate::{Error, Result, profile, safe_relative};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use fluent_uri::Uri;
use percent_encoding::percent_decode_str;
use rmcp::model::{ClientCapabilities, Implementation, ProtocolVersion, RequestMetaObject};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Draft revision, available only with the experimental Cargo feature.
pub const VERSION: &str = "2027-03-30";

/// Proposed metadata-first Files capability.
pub const FILES: &str = "io.modelcontextprotocol/files";
/// Proposed interceptor capability.
pub const INTERCEPTORS: &str = "io.modelcontextprotocol/interceptors";
/// Proposed event capability.
pub const EVENTS: &str = "io.modelcontextprotocol/events";
/// Proposed server variant capability.
pub const VARIANTS: &str = "io.modelcontextprotocol/variants";
/// Proposed resource operation capability.
pub const FILESYSTEMS: &str = "io.modelcontextprotocol/filesystems";

const EXTENSIONS: [&str; 5] = [FILES, INTERCEPTORS, EVENTS, VARIANTS, FILESYSTEMS];

/// Validate a draft shape, including the shared released definitions it uses.
///
/// # Errors
/// Rejects unknown definitions or invalid values.
pub fn validate(reference: &str, value: &Value) -> Result<()> {
    profile::validate_preview(reference, value)
}

fn check(module: &str, definition: &str, value: &Value) -> Result<()> {
    validate(
        &format!("experimental/{VERSION}/{module}.schema.json#/$defs/{definition}"),
        value,
    )
}

/// Opted-in, mutually supported preview capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Negotiation {
    protocol_version: &'static str,
    extensions: Vec<&'static str>,
}

impl Negotiation {
    /// Select only explicitly requested, known and peer-supported extensions.
    /// With opt-in disabled, returns the released revision and no extensions.
    #[must_use]
    pub fn select(enabled: bool, requested: &[String], peer: &[String]) -> Self {
        let mut extensions: Vec<_> = if enabled {
            EXTENSIONS
                .into_iter()
                .filter(|extension| {
                    requested.iter().any(|s| s == extension) && peer.iter().any(|s| s == extension)
                })
                .collect()
        } else {
            Vec::new()
        };
        extensions.sort_unstable();
        Self {
            protocol_version: if enabled { VERSION } else { crate::VERSION },
            extensions,
        }
    }

    /// The selected wire revision.
    #[must_use]
    pub const fn protocol_version(&self) -> &str {
        self.protocol_version
    }

    /// Mutually supported draft extensions, in deterministic order.
    #[must_use]
    pub fn extensions(&self) -> &[&str] {
        &self.extensions
    }

    /// Reject use of a draft extension that was not negotiated.
    ///
    /// # Errors
    /// Returns unsupported if the extension is absent.
    pub fn require(&self, extension: &str) -> Result<()> {
        if self.extensions.contains(&extension) {
            Ok(())
        } else {
            Err(Error::new("unsupported"))
        }
    }

    /// Build self-contained preview metadata for the SDK's custom-request
    /// transport. Any unnegotiated draft capabilities are removed.
    ///
    /// # Errors
    /// Rejects a disabled negotiation or invalid capability metadata.
    pub fn metadata(
        &self,
        info: Implementation,
        mut capabilities: ClientCapabilities,
    ) -> Result<RequestMetaObject> {
        if self.protocol_version != VERSION {
            return Err(Error::new("unsupported"));
        }
        let extensions = capabilities.extensions.get_or_insert_default();
        extensions.retain(|name, _| {
            !EXTENSIONS.contains(&name.as_str()) || self.extensions.contains(&name.as_str())
        });
        for extension in &self.extensions {
            extensions.entry((*extension).into()).or_default();
        }
        let version: ProtocolVersion = crate::from_json(json!(VERSION))?;
        let meta = RequestMetaObject::with_client_context(version, info, capabilities);
        check("core", "RequestMetaObject", &crate::to_json(&meta)?)?;
        Ok(meta)
    }
}

/// A decoded CIMD draft-03 fetch outcome. Fetching and authorization remain
/// host responsibilities; this helper performs no network requests.
pub struct CimdFetch<'a> {
    /// Requested metadata document draft.
    pub draft: &'a str,
    /// JSON metadata document.
    pub document: &'a Value,
    /// Original client identifier.
    pub requested_id: &'a str,
    /// Actual fetched identifier.
    pub fetched_id: &'a str,
    /// HTTP response status.
    pub status: u16,
    /// Whether the fetch followed a redirect.
    pub redirected: bool,
}

impl CimdFetch<'_> {
    /// Validate the draft document and its retrieval binding.
    ///
    /// # Errors
    /// Rejects another draft, invalid documents, redirects or ID mismatch.
    pub fn validate(&self) -> Result<()> {
        if self.draft != "03" {
            return Err(Error::new("unsupported_draft"));
        }
        check("core", "CimdDraft03", self.document).map_err(|_| Error::new("invalid_document"))?;
        let id = self.document["client_id"]
            .as_str()
            .ok_or(Error::new("invalid_document"))?;
        let url = Uri::parse(id).map_err(|_| Error::new("invalid_document"))?;
        let decoded = percent_decode_str(url.path().as_str())
            .decode_utf8()
            .map_err(|_| Error::new("invalid_document"))?;
        if !safe_relative(decoded.trim_start_matches('/')) {
            return Err(Error::new("invalid_document"));
        }
        if id != self.requested_id || id != self.fetched_id {
            return Err(Error::new("identifier_mismatch"));
        }
        if self.status != 200 || self.redirected {
            return Err(Error::new("invalid_fetch"));
        }
        Ok(())
    }
}

/// Plan out-of-band uploads for a metadata-first call. No transfer is initiated.
///
/// # Errors
/// Rejects malformed or duplicate files, size violations and unnegotiated uploads.
pub fn plan_uploads(files: &[Value], max_size: u64, upload_supported: bool) -> Result<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut required = Vec::new();
    for file in files {
        check("files", "FileInput", file).map_err(|_| Error::new("invalid_file"))?;
        let id = file["id"].as_str().ok_or(Error::new("invalid_file"))?;
        let size = file["size"].as_u64().ok_or(Error::new("invalid_file"))?;
        if !seen.insert(id) {
            return Err(Error::new("duplicate_file_id"));
        }
        if size > max_size {
            return Err(Error::new("size_limit"));
        }
        if let Some(data) = file.get("data").and_then(Value::as_str) {
            if data.len() as u64 > size.div_ceil(3).saturating_mul(4) {
                return Err(Error::new("size_mismatch"));
            }
            let bytes = STANDARD
                .decode(data)
                .map_err(|_| Error::new("invalid_file"))?;
            if bytes.len() as u64 != size {
                return Err(Error::new("size_mismatch"));
            }
        } else if size > 0 {
            if !upload_supported {
                return Err(Error::new("unsupported"));
            }
            required.push(id.to_owned());
        }
    }
    Ok(required)
}

/// Construct an upload-required result from host-supplied validated targets.
///
/// # Errors
/// Rejects invalid target descriptors or continuation state.
pub fn upload_required(targets: &[Value], state: &crate::ContinuationToken) -> Result<Value> {
    let result = json!({"resultType":"upload_required","uploads":targets,"requestState":state});
    check("files", "UploadRequiredResult", &result)?;
    Ok(result)
}

/// Applicable interceptor names, ordered according to the draft profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InterceptorOrder {
    /// All validators, in name order.
    pub validators: Vec<String>,
    /// Mutators, sorted by phase priority and name.
    pub mutators: Vec<String>,
}

/// Select hooks for one event and phase without executing them.
///
/// # Errors
/// Rejects invalid descriptors and duplicate names.
pub fn interceptor_order(
    interceptors: &[Value],
    event: &str,
    phase: &str,
) -> Result<InterceptorOrder> {
    let mut seen = BTreeSet::new();
    let mut validators = Vec::new();
    let mut mutators = Vec::new();
    for item in interceptors {
        check("interceptors", "Interceptor", item)?;
        let name = item["name"]
            .as_str()
            .ok_or(Error::new("invalid_interceptor"))?;
        if !seen.insert(name) {
            return Err(Error::new("duplicate_name"));
        }
        let hooks = item["hooks"]
            .as_array()
            .ok_or(Error::new("invalid_interceptor"))?;
        if !hooks.iter().any(|hook| {
            hook["phase"] == phase
                && hook["events"]
                    .as_array()
                    .is_some_and(|events| events.iter().any(|e| e == event || e == "*"))
        }) {
            continue;
        }
        match item["type"].as_str() {
            Some("validation") => validators.push(name.to_owned()),
            Some("mutation") => {
                let hint = &item["priorityHint"];
                let priority = hint
                    .as_i64()
                    .or_else(|| hint[phase].as_i64())
                    .unwrap_or_default();
                mutators.push((priority, name.to_owned()));
            }
            _ => return Err(Error::new("invalid_interceptor")),
        }
    }
    validators.sort_unstable();
    mutators.sort_unstable();
    Ok(InterceptorOrder {
        validators,
        mutators: mutators.into_iter().map(|(_, name)| name).collect(),
    })
}

/// One bounded deduplication set for an event subscription.
pub struct EventDeduplicator {
    seen: BTreeSet<String>,
    max_seen: usize,
}

impl EventDeduplicator {
    /// Start a subscription with a bounded set of already observed IDs.
    ///
    /// # Errors
    /// Rejects a seed that exceeds the configured capacity.
    pub fn new(seen: impl IntoIterator<Item = String>, max_seen: usize) -> Result<Self> {
        let seen: BTreeSet<_> = seen.into_iter().collect();
        if seen.len() > max_seen {
            return Err(Error::new("size_limit"));
        }
        Ok(Self { seen, max_seen })
    }

    /// Validate and select new occurrences for the named event. The batch is
    /// committed atomically to the deduplication set.
    ///
    /// # Errors
    /// Rejects invalid payload schemas or a full deduplication set.
    pub fn accept(&mut self, name: &str, schema: &Value, events: &[Value]) -> Result<Vec<Value>> {
        let validator = profile::application_schema(schema)?;
        let mut seen = self.seen.clone();
        let mut output = Vec::new();
        for event in events {
            if event["name"] != name
                || !validator.is_valid(&event["data"])
                || check("events", "EventOccurrence", event).is_err()
            {
                continue;
            }
            let id = event["eventId"]
                .as_str()
                .ok_or(Error::new("invalid_event"))?;
            if seen.insert(id.to_owned()) {
                if seen.len() > self.max_seen {
                    return Err(Error::new("size_limit"));
                }
                output.push(event.clone());
            }
        }
        self.seen = seen;
        Ok(output)
    }

    /// Previously seen IDs, in deterministic order.
    #[must_use]
    pub const fn seen(&self) -> &BTreeSet<String> {
        &self.seen
    }
}

/// Select the explicitly requested variant, or the first advertised variant.
/// Catalog values are kept opaque to support future draft schema updates.
///
/// # Errors
/// Rejects empty/duplicate variant sets, unknown selections and missing catalogs.
pub fn select_variant<'a, T>(
    available: &'a [String],
    selected: Option<&str>,
    catalogs: &'a BTreeMap<String, T>,
) -> Result<(&'a str, &'a T)> {
    let first = available.first().ok_or(Error::new("invalid_variants"))?;
    if available.iter().collect::<BTreeSet<_>>().len() != available.len() {
        return Err(Error::new("invalid_variants"));
    }
    let selected = selected.unwrap_or(first);
    let name = available
        .iter()
        .find(|name| name.as_str() == selected)
        .ok_or(Error::new("unknown_variant"))?;
    let catalog = catalogs.get(name).ok_or(Error::new("unknown_variant"))?;
    Ok((name, catalog))
}

/// Validate a revision-conditional write/delete before applying it. Call this
/// inside the host's atomic storage transaction; it does not modify files.
///
/// # Errors
/// Rejects missing, contradictory or stale preconditions.
pub fn check_revision(
    method: &str,
    current: Option<&str>,
    if_match: Option<&str>,
    if_none_match: Option<&str>,
) -> Result<()> {
    if !matches!(method, "resources/write" | "resources/delete") {
        return Err(Error::new("unsupported"));
    }
    match (if_match, if_none_match) {
        (None, Some("*")) if method == "resources/write" => {
            if current.is_none() {
                Ok(())
            } else {
                Err(Error::new("already_exists"))
            }
        }
        (Some(expected), None) => match current {
            None => Err(Error::new("not_found")),
            Some(actual) if actual == expected => Ok(()),
            Some(_) => Err(Error::new("revision_mismatch")),
        },
        _ => Err(Error::new("invalid_precondition")),
    }
}

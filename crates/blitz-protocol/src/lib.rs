//! Stateless MCP 2026-07-28 profile layered on the official Rust SDK.
//!
//! The SDK owns the wire model and transports. Blitz adds strict profile
//! validation, nominal identifiers, deterministic serialization and small
//! composable adapters; no session or compatibility negotiation is required.

mod identifiers;
mod json;
pub mod profile;
mod server;

#[cfg(feature = "experimental-2027-03-30")]
pub mod experimental;

pub use identifiers::{
    ContinuationToken, ResourceUri, Sha256Digest, SkillUri, SubscriptionId, TaskId, safe_relative,
};
pub use json::{canonical_json, compact_json, from_json, parse_json, to_json};
pub use rmcp;
pub use server::{
    Stable, ToolCall, request_meta, require_stable_meta, serve_stateless,
    validate_client_capabilities, validate_input_required, validate_server_capabilities,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{fmt, time::SystemTime};

/// The sole stable protocol version supported by Blitz.
pub const VERSION: &str = "2026-07-28";
/// Integer bound shared by the cross-language conformance profile.
pub const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Bounded error identifier. Diagnostics intentionally omit application data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(&'static str);

impl Error {
    /// Create an error with a static, non-sensitive diagnostic.
    #[must_use]
    pub const fn new(reason: &'static str) -> Self {
        Self(reason)
    }

    /// Machine-readable local error reason (not a JSON-RPC error code).
    #[must_use]
    pub const fn reason(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Error {}

impl From<Error> for rmcp::ErrorData {
    fn from(error: Error) -> Self {
        match error.reason() {
            "storage" | "store_full" | "clock" | "serialization" => {
                Self::internal_error(error.reason(), None)
            }
            "unsupported" => Self::new(
                rmcp::model::ErrorCode::METHOD_NOT_FOUND,
                error.reason(),
                None,
            ),
            _ => Self::invalid_params(error.reason(), None),
        }
    }
}

/// Result type shared by synchronous domain policies.
pub type Result<T> = std::result::Result<T, Error>;

/// Decode exactly one text or base64 blob representation, bounded by raw bytes.
///
/// # Errors
/// Rejects ambiguous or malformed content and payloads above `max_bytes`.
pub fn decode_contents(value: &Value, max_bytes: usize) -> Result<Vec<u8>> {
    match (value.get("text"), value.get("blob")) {
        (Some(Value::String(text)), None) if text.len() <= max_bytes => {
            Ok(text.as_bytes().to_vec())
        }
        (Some(Value::String(_)), None) => Err(Error::new("size_limit")),
        (None, Some(Value::String(blob))) => {
            if blob.len() > max_bytes.div_ceil(3).saturating_mul(4) {
                return Err(Error::new("size_limit"));
            }
            let bytes = STANDARD
                .decode(blob)
                .map_err(|_| Error::new("invalid_contents"))?;
            if bytes.len() > max_bytes {
                return Err(Error::new("size_limit"));
            }
            Ok(bytes)
        }
        _ => Err(Error::new("invalid_contents")),
    }
}

/// Current Unix time in milliseconds.
///
/// # Errors
/// Fails if the system time precedes the epoch or exceeds the profile range.
pub fn now_ms() -> Result<u64> {
    let millis = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| Error::new("clock"))?
        .as_millis();
    let millis = u64::try_from(millis).map_err(|_| Error::new("clock"))?;
    if millis > MAX_SAFE_INTEGER {
        return Err(Error::new("clock"));
    }
    Ok(millis)
}

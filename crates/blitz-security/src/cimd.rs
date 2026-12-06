//! Client ID Metadata Document (CIMD) fetch-outcome validation.
//!
//! The stable profile implements `draft-ietf-oauth-client-id-metadata-document-00`.
//! Later drafts are never selected implicitly: a caller opts in by
//! registering a preview validator, for example the `2027-03-30` draft-03
//! validator (see [`CimdOptions::with_draft03`] behind the
//! `experimental-2027-03-30` feature). No network request is performed.

use blitz_protocol::{Error, Result, profile};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::{collections::BTreeMap, fmt, sync::Arc};

/// Decoded outcome of fetching a client's metadata document.
#[derive(Clone, Copy, Debug)]
pub struct CimdFetch<'a> {
    /// Requested CIMD draft, for example `"00"`.
    pub draft: &'a str,
    /// Decoded JSON metadata document.
    pub document: &'a Value,
    /// Client identifier the authorization request named.
    pub requested_id: &'a str,
    /// Identifier of the document actually fetched.
    pub fetched_id: &'a str,
    /// HTTP status of the fetch.
    pub status: u16,
    /// Whether the fetch followed a redirect.
    pub redirected: bool,
}

/// Explicitly registered validator for a non-stable draft.
pub type CimdValidator = Arc<dyn Fn(&CimdFetch<'_>) -> Result<()> + Send + Sync>;

/// CIMD options. The default accepts only the stable draft-00.
#[derive(Clone, Default)]
pub struct CimdOptions {
    preview: BTreeMap<String, CimdValidator>,
}

impl fmt::Debug for CimdOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CimdOptions")
            .field("preview", &self.preview.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl CimdOptions {
    /// Opt into delegating `draft` wholesale to `validator`.
    #[must_use]
    pub fn with_preview(mut self, draft: impl Into<String>, validator: CimdValidator) -> Self {
        self.preview.insert(draft.into(), validator);
        self
    }

    /// Opt into the `2027-03-30` CIMD draft-03 validator.
    #[cfg(feature = "experimental-2027-03-30")]
    #[must_use]
    pub fn with_draft03(self) -> Self {
        self.with_preview(
            "03",
            Arc::new(|fetch: &CimdFetch<'_>| {
                blitz_protocol::experimental::CimdFetch {
                    draft: fetch.draft,
                    document: fetch.document,
                    requested_id: fetch.requested_id,
                    fetched_id: fetch.fetched_id,
                    status: fetch.status,
                    redirected: fetch.redirected,
                }
                .validate()
            }),
        )
    }
}

/// Validate a CIMD fetch outcome.
///
/// # Errors
/// `unsupported_draft` for drafts that were not opted into,
/// `invalid_document` for documents outside the draft or with dot segments,
/// `identifier_mismatch` unless the requested, fetched and declared
/// identifiers are byte-identical, and `invalid_fetch` for non-200 or
/// redirected retrievals.
pub fn check_cimd(fetch: &CimdFetch<'_>, options: &CimdOptions) -> Result<()> {
    if fetch.draft != "00" {
        return match options.preview.get(fetch.draft) {
            Some(validator) => validator(fetch),
            None => Err(Error::new("unsupported_draft")),
        };
    }
    profile::check("security", "CimdDraft00", fetch.document)
        .map_err(|_| Error::new("invalid_document"))?;
    let id = fetch.document["client_id"]
        .as_str()
        .ok_or(Error::new("invalid_document"))?;
    let rest = id
        .strip_prefix("https://")
        .ok_or(Error::new("invalid_document"))?;
    let path = rest.find('/').map_or("", |i| &rest[i..]);
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let decoded = percent_decode_str(path)
        .decode_utf8()
        .map_err(|_| Error::new("invalid_document"))?;
    if decoded.split('/').any(|part| part == "." || part == "..") {
        return Err(Error::new("invalid_document"));
    }
    if fetch.requested_id != id || fetch.fetched_id != id {
        return Err(Error::new("identifier_mismatch"));
    }
    if fetch.status != 200 || fetch.redirected {
        return Err(Error::new("invalid_fetch"));
    }
    Ok(())
}

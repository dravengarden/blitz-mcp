//! OAuth 2.1 resource-server policy, supply-chain pinning and static
//! metadata auditing for stateless MCP `2026-07-28`.
//!
//! The crate is a set of independent, synchronous policy functions plus a
//! small Tower layer. It never parses or verifies JWTs, never performs
//! network requests and never logs credentials: token verification,
//! JOSE signature checks, CIMD retrieval and token exchange are host hooks.
//!
//! - [`oauth`]: Protected Resource Metadata (RFC 9728), RFC 8707 audience
//!   binding, step-up `insufficient_scope` challenges and RFC 9207 issuer
//!   checks.
//! - [`middleware`]: a Tower layer enforcing Bearer authorization over HTTP.
//! - [`cimd`]: stable CIMD `draft-00` fetch-outcome validation, with an
//!   explicit hook for the opt-in `2027-03-30` draft-03 validator.
//! - [`dpop`]: decoded RFC 9449 proof shape and binding checks with
//!   signature and replay hooks.
//! - [`exchange`]: an RFC 8693 token-exchange adapter interface.
//! - [`lockfile`]: fail-closed SHA-256 pins over canonical snapshots.
//! - [`audit`]: strict-mode schema linting, tool annotation consistency and
//!   tool/skill metadata hygiene for development and CI.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod audit;
pub mod cimd;
pub mod dpop;
pub mod exchange;
pub mod lockfile;
pub mod middleware;
pub mod oauth;

pub use audit::{
    AuditOptions, Finding, Severity, ToolBehavior, audit_skill_metadata, audit_tool_metadata,
    audit_tools, check_tool_annotations, has_errors, lint_strict_schema,
};
pub use cimd::{CimdFetch, CimdOptions, CimdValidator, check_cimd};
pub use dpop::{
    DpopClaims, DpopExpectation, DpopHeader, DpopProof, DpopReplayGuard, DpopSignatureVerifier,
    access_token_hash, jwk_thumbprint, verify_dpop, verify_dpop_binding,
};
pub use exchange::{
    ACCESS_TOKEN_TYPE, ID_TOKEN_TYPE, JWT_TOKEN_TYPE, REFRESH_TOKEN_TYPE,
    TOKEN_EXCHANGE_GRANT_TYPE, TokenExchangeRequest, TokenExchangeResponse, TokenExchanger,
    token_exchange_form,
};
pub use lockfile::{
    Lockfile, LockfileVerification, SERVER_CARD_PIN, SKILLS_MANIFEST_PIN, TOOLS_LIST_PIN,
    snapshot_digest, verify_lockfile,
};
pub use middleware::{
    BearerAuthLayer, BearerAuthService, TokenVerifier, metadata_path, metadata_response,
};
pub use oauth::{
    AccessGrant, AuthorizationDecision, AuthorizationPolicy, AuthorizationServerMetadata,
    PROTECTED_RESOURCE_METADATA_PATH, ProtectedResourceMetadata, authorize,
    protected_resource_metadata_url, validate_issuer,
};

use blitz_protocol::{Error, Result};

/// Whether `value` is an absolute `https://` URI with a host, no whitespace
/// and (unless `fragment` is allowed) no fragment.
pub(crate) fn https_uri(value: &str, fragment: bool) -> bool {
    if !value.starts_with("https://") || value.chars().any(char::is_whitespace) {
        return false;
    }
    fluent_uri::Uri::parse(value).is_ok_and(|uri| {
        uri.authority()
            .is_some_and(|authority| !authority.host().is_empty())
            && (fragment || uri.fragment().is_none())
    })
}

/// Header-parameter safety: no quotes, backslashes or control characters.
pub(crate) fn header_safe(value: &str) -> bool {
    !value
        .chars()
        .any(|c| c == '"' || c == '\\' || c.is_control())
}

pub(crate) fn require(condition: bool, reason: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(Error::new(reason))
    }
}

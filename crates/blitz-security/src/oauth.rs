//! OAuth 2.1 resource-server metadata and authorization decisions.
//!
//! Inputs are the decoded outcome of a trusted token-verification hook.
//! Audience binding (RFC 8707) and issuer comparison (RFC 9207) are exact
//! string comparisons: identifiers are never normalized.

use crate::{header_safe, https_uri, require};
use blitz_protocol::{Error, Result, profile};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// RFC 9728 well-known path prefix for Protected Resource Metadata.
pub const PROTECTED_RESOURCE_METADATA_PATH: &str = "/.well-known/oauth-protected-resource";

/// RFC 9728 Protected Resource Metadata for an MCP server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtectedResourceMetadata {
    /// Canonical HTTPS resource identifier of the MCP server.
    pub resource: String,
    /// Issuer identifiers of trusted authorization servers.
    pub authorization_servers: Vec<String>,
    /// Scopes understood by this resource.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes_supported: Option<Vec<String>>,
    /// Supported bearer token presentation methods (`header` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_methods_supported: Option<Vec<String>>,
}

impl ProtectedResourceMetadata {
    /// Metadata for `resource` trusting `authorization_servers`, advertising
    /// header-only bearer presentation.
    #[must_use]
    pub fn new(resource: impl Into<String>, authorization_servers: Vec<String>) -> Self {
        Self {
            resource: resource.into(),
            authorization_servers,
            scopes_supported: None,
            bearer_methods_supported: Some(vec!["header".into()]),
        }
    }

    /// Decode and validate a metadata document.
    ///
    /// # Errors
    /// Returns `invalid_metadata` for documents outside the profile.
    pub fn from_json(value: &Value) -> Result<Self> {
        profile::check("security", "ProtectedResourceMetadata", value)
            .map_err(|_| Error::new("invalid_metadata"))?;
        let metadata: Self =
            serde_json::from_value(value.clone()).map_err(|_| Error::new("invalid_metadata"))?;
        metadata.validate()?;
        Ok(metadata)
    }

    /// Validate the metadata, including the RFC 9728 fragment prohibition.
    ///
    /// # Errors
    /// Returns `invalid_metadata` when a constraint is violated.
    pub fn validate(&self) -> Result<()> {
        let valid = https_uri(&self.resource, false)
            && !self.authorization_servers.is_empty()
            && unique(&self.authorization_servers)
            && self
                .authorization_servers
                .iter()
                .all(|s| https_uri(s, true))
            && self
                .scopes_supported
                .as_ref()
                .is_none_or(|scopes| unique(scopes) && scopes.iter().all(|s| !s.is_empty()))
            && self
                .bearer_methods_supported
                .as_ref()
                .is_none_or(|methods| unique(methods) && methods.iter().all(|m| m == "header"));
        require(valid, "invalid_metadata")
    }

    /// The RFC 9728 well-known URL at which this document is published.
    ///
    /// # Errors
    /// Rejects an invalid resource identifier.
    pub fn url(&self) -> Result<String> {
        protected_resource_metadata_url(&self.resource)
    }
}

/// RFC 8414 Authorization Server Metadata subset used by MCP clients.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizationServerMetadata {
    /// Issuer identifier.
    pub issuer: String,
    /// Authorization endpoint.
    pub authorization_endpoint: String,
    /// Token endpoint.
    pub token_endpoint: String,
    /// Whether Client ID Metadata Documents are supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id_metadata_document_supported: Option<bool>,
    /// PKCE challenge methods; must contain `S256`.
    pub code_challenge_methods_supported: Vec<String>,
}

impl AuthorizationServerMetadata {
    /// Decode and validate a metadata document.
    ///
    /// # Errors
    /// Returns `invalid_metadata` for documents outside the profile.
    pub fn from_json(value: &Value) -> Result<Self> {
        profile::check("security", "AuthorizationServerMetadata", value)
            .map_err(|_| Error::new("invalid_metadata"))?;
        let metadata: Self =
            serde_json::from_value(value.clone()).map_err(|_| Error::new("invalid_metadata"))?;
        metadata.validate()?;
        Ok(metadata)
    }

    /// Validate HTTPS endpoints and mandatory PKCE `S256` support.
    ///
    /// # Errors
    /// Returns `invalid_metadata` when a constraint is violated.
    pub fn validate(&self) -> Result<()> {
        require(
            https_uri(&self.issuer, true)
                && https_uri(&self.authorization_endpoint, true)
                && https_uri(&self.token_endpoint, true)
                && self
                    .code_challenge_methods_supported
                    .iter()
                    .any(|m| m == "S256"),
            "invalid_metadata",
        )
    }
}

/// Derive the RFC 9728 metadata URL by inserting the well-known path
/// between the authority and the resource path.
///
/// # Errors
/// Returns `invalid_resource` for non-HTTPS identifiers or ones carrying a
/// query or fragment.
pub fn protected_resource_metadata_url(resource: &str) -> Result<String> {
    if !https_uri(resource, false) || resource.contains('?') {
        return Err(Error::new("invalid_resource"));
    }
    let rest = &resource["https://".len()..];
    let (authority, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    let path = if path == "/" { "" } else { path };
    Ok(format!(
        "https://{authority}{PROTECTED_RESOURCE_METADATA_PATH}{path}"
    ))
}

/// What a protected MCP endpoint requires of a verified grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorizationPolicy {
    resource: String,
    resource_metadata: String,
    required_scopes: Vec<String>,
}

impl AuthorizationPolicy {
    /// Create a policy for `resource`, advertising `resource_metadata` in
    /// challenges and requiring every scope in `required_scopes`.
    ///
    /// # Errors
    /// Returns `invalid_policy` for values that are unsafe in a header.
    pub fn new(
        resource: impl Into<String>,
        resource_metadata: impl Into<String>,
        required_scopes: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self> {
        let resource = resource.into();
        let resource_metadata = resource_metadata.into();
        let required_scopes: BTreeSet<String> =
            required_scopes.into_iter().map(Into::into).collect();
        let valid = !resource.is_empty()
            && header_safe(&resource)
            && !resource_metadata.is_empty()
            && header_safe(&resource_metadata)
            && required_scopes
                .iter()
                .all(|s| !s.is_empty() && header_safe(s) && !s.contains(' '));
        require(valid, "invalid_policy")?;
        Ok(Self {
            resource,
            resource_metadata,
            required_scopes: required_scopes.into_iter().collect(),
        })
    }

    /// Policy derived from Protected Resource Metadata.
    ///
    /// # Errors
    /// Rejects invalid metadata or unsafe scopes.
    pub fn for_metadata(
        metadata: &ProtectedResourceMetadata,
        required_scopes: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self> {
        metadata.validate()?;
        Self::new(metadata.resource.clone(), metadata.url()?, required_scopes)
    }

    /// The protected resource identifier.
    #[must_use]
    pub fn resource(&self) -> &str {
        &self.resource
    }

    /// The advertised metadata URL.
    #[must_use]
    pub fn resource_metadata(&self) -> &str {
        &self.resource_metadata
    }

    /// Required scopes, sorted and unique.
    #[must_use]
    pub fn required_scopes(&self) -> &[String] {
        &self.required_scopes
    }

    /// Decision for a request that presented no bearer token.
    #[must_use]
    pub fn missing_token(&self) -> AuthorizationDecision {
        AuthorizationDecision {
            status: 401,
            error: None,
            www_authenticate: Some(format!(
                "Bearer resource_metadata=\"{}\"",
                self.resource_metadata
            )),
        }
    }

    pub(crate) fn invalid_token(&self) -> AuthorizationDecision {
        AuthorizationDecision {
            status: 401,
            error: Some("invalid_token"),
            www_authenticate: Some(format!(
                "Bearer error=\"invalid_token\", resource_metadata=\"{}\"",
                self.resource_metadata
            )),
        }
    }
}

/// Decoded outcome of a trusted token-verification hook.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessGrant {
    /// Whether the hook verified the token's integrity, lifetime and issuer.
    pub verified: bool,
    /// Audiences (RFC 8707 resource indicators) bound to the token.
    pub audiences: Vec<String>,
    /// Granted scopes.
    pub scopes: Vec<String>,
    /// Token issuer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    /// Authenticated subject.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Expiry in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// `DPoP` key confirmation (`cnf.jkt`) when sender-constrained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation_jkt: Option<String>,
}

/// Authorization outcome as an HTTP status and optional challenge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorizationDecision {
    /// 200, 401 or 403.
    pub status: u16,
    /// RFC 6750 error code.
    pub error: Option<&'static str>,
    /// `WWW-Authenticate` header value for denials.
    pub www_authenticate: Option<String>,
}

impl AuthorizationDecision {
    /// Whether the request may proceed.
    #[must_use]
    pub const fn allowed(&self) -> bool {
        self.status == 200
    }
}

/// Decide whether a verified grant may access the protected resource.
///
/// Unverified grants and grants without the exact resource audience yield
/// `401 invalid_token`; missing scopes yield a `403 insufficient_scope`
/// step-up challenge listing every required scope.
#[must_use]
pub fn authorize(policy: &AuthorizationPolicy, grant: &AccessGrant) -> AuthorizationDecision {
    if !grant.verified || !grant.audiences.iter().any(|a| a == &policy.resource) {
        return policy.invalid_token();
    }
    if policy
        .required_scopes
        .iter()
        .all(|required| grant.scopes.iter().any(|s| s == required))
    {
        return AuthorizationDecision {
            status: 200,
            error: None,
            www_authenticate: None,
        };
    }
    AuthorizationDecision {
        status: 403,
        error: Some("insufficient_scope"),
        www_authenticate: Some(format!(
            "Bearer error=\"insufficient_scope\", scope=\"{}\", resource_metadata=\"{}\"",
            policy.required_scopes.join(" "),
            policy.resource_metadata
        )),
    }
}

/// RFC 9207: the authorization response `iss` must exactly equal the
/// issuer the client selected. An absent or empty `iss` fails.
#[must_use]
pub fn validate_issuer(expected_issuer: &str, iss: Option<&str>) -> bool {
    iss.is_some_and(|iss| !iss.is_empty() && iss == expected_issuer)
}

fn unique(values: &[String]) -> bool {
    values.iter().collect::<BTreeSet<_>>().len() == values.len()
}

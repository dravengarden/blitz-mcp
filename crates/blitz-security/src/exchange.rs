//! RFC 8693 OAuth 2.0 Token Exchange adapter interface.
//!
//! A gateway exchanges the token it received for one audience-restricted to
//! a downstream resource instead of forwarding the original token. The HTTP
//! call to the authorization server is a host [`TokenExchanger`].

use crate::{https_uri, require};
use blitz_protocol::{Error, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt, future::Future};

/// Grant type for RFC 8693 token exchange.
pub const TOKEN_EXCHANGE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
/// Token type URN for OAuth access tokens.
pub const ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";
/// Token type URN for refresh tokens.
pub const REFRESH_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:refresh_token";
/// Token type URN for ID tokens.
pub const ID_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:id_token";
/// Token type URN for JWTs.
pub const JWT_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:jwt";

/// A token-exchange request.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TokenExchangeRequest {
    /// Token being exchanged.
    pub subject_token: String,
    /// Token type URN of `subject_token`.
    pub subject_token_type: String,
    /// RFC 8707 target resource.
    pub resource: Option<String>,
    /// Logical target audience.
    pub audience: Option<String>,
    /// Requested scopes.
    pub scopes: Vec<String>,
    /// Requested issued token type URN.
    pub requested_token_type: Option<String>,
    /// Token of the acting party.
    pub actor_token: Option<String>,
    /// Token type URN of `actor_token`.
    pub actor_token_type: Option<String>,
}

impl fmt::Debug for TokenExchangeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Tokens are credentials: never format them.
        f.debug_struct("TokenExchangeRequest")
            .field("subject_token_type", &self.subject_token_type)
            .field("resource", &self.resource)
            .field("audience", &self.audience)
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

/// A successful token-exchange response.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenExchangeResponse {
    /// Issued token.
    pub access_token: String,
    /// Token type URN of the issued token.
    pub issued_token_type: String,
    /// Presentation type, for example `Bearer` or `N_A`.
    pub token_type: String,
    /// Lifetime in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<u64>,
    /// Granted scopes (space separated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Refresh token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
}

impl fmt::Debug for TokenExchangeResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenExchangeResponse")
            .field("issued_token_type", &self.issued_token_type)
            .field("token_type", &self.token_type)
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl TokenExchangeResponse {
    /// Validate required members.
    ///
    /// # Errors
    /// Returns `invalid_token_exchange` when a required member is empty.
    pub fn validate(&self) -> Result<()> {
        require(
            !self.access_token.is_empty()
                && !self.issued_token_type.is_empty()
                && !self.token_type.is_empty(),
            "invalid_token_exchange",
        )
    }
}

/// Host hook performing the exchange at the authorization server.
pub trait TokenExchanger: Send + Sync {
    /// Exchange the request's subject token.
    fn exchange(
        &self,
        request: &TokenExchangeRequest,
    ) -> impl Future<Output = Result<TokenExchangeResponse>> + Send;
}

fn urn(value: &str) -> bool {
    value.starts_with("urn:") && value.len() > 4 && !value.chars().any(char::is_whitespace)
}

/// Ordered `application/x-www-form-urlencoded` parameters for a request.
///
/// # Errors
/// Returns `invalid_token_exchange` for empty subject tokens, non-URN token
/// types, non-HTTPS resources or an actor token without its type.
pub fn token_exchange_form(request: &TokenExchangeRequest) -> Result<Vec<(&'static str, String)>> {
    let valid = !request.subject_token.is_empty()
        && urn(&request.subject_token_type)
        && request
            .resource
            .as_deref()
            .is_none_or(|r| https_uri(r, false))
        && request.audience.as_deref().is_none_or(|a| !a.is_empty())
        && request.requested_token_type.as_deref().is_none_or(urn)
        && request.actor_token.is_some() == request.actor_token_type.is_some()
        && request.actor_token.as_deref().is_none_or(|t| !t.is_empty())
        && request.actor_token_type.as_deref().is_none_or(urn)
        && request
            .scopes
            .iter()
            .all(|s| !s.is_empty() && !s.contains(' '));
    if !valid {
        return Err(Error::new("invalid_token_exchange"));
    }
    let mut form = vec![
        ("grant_type", TOKEN_EXCHANGE_GRANT_TYPE.to_owned()),
        ("subject_token", request.subject_token.clone()),
        ("subject_token_type", request.subject_token_type.clone()),
    ];
    let optional = [
        ("resource", request.resource.clone()),
        ("audience", request.audience.clone()),
        (
            "scope",
            (!request.scopes.is_empty()).then(|| {
                request
                    .scopes
                    .iter()
                    .map(String::as_str)
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join(" ")
            }),
        ),
        ("requested_token_type", request.requested_token_type.clone()),
        ("actor_token", request.actor_token.clone()),
        ("actor_token_type", request.actor_token_type.clone()),
    ];
    form.extend(
        optional
            .into_iter()
            .filter_map(|(key, value)| value.map(|v| (key, v))),
    );
    Ok(form)
}

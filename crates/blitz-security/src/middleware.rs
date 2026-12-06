//! Tower layer enforcing OAuth 2.1 Bearer authorization over HTTP.
//!
//! The layer extracts exactly one `Authorization: Bearer` credential,
//! delegates verification to a host [`TokenVerifier`], applies
//! [`authorize`] and either forwards the request with the [`AccessGrant`]
//! in its extensions or answers with a `401`/`403` challenge. Tokens are
//! never logged, echoed or accepted from query strings.

use crate::oauth::{
    AccessGrant, AuthorizationDecision, AuthorizationPolicy, ProtectedResourceMetadata, authorize,
};
use blitz_protocol::{Error, Result};
use http::{HeaderValue, Request, Response, StatusCode, header};
use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tower::{Layer, Service};

/// Host hook that verifies an access token (signature, lifetime, issuer,
/// revocation) and returns its decoded grant. Any error is reported to the
/// client only as `invalid_token`.
pub trait TokenVerifier: Send + Sync + 'static {
    /// Verify `token` presented with the request described by `request`.
    fn verify(
        &self,
        token: &str,
        request: &http::request::Parts,
    ) -> impl Future<Output = Result<AccessGrant>> + Send;
}

/// Layer producing [`BearerAuthService`].
pub struct BearerAuthLayer<V> {
    policy: Arc<AuthorizationPolicy>,
    verifier: Arc<V>,
}

impl<V> Clone for BearerAuthLayer<V> {
    fn clone(&self) -> Self {
        Self {
            policy: Arc::clone(&self.policy),
            verifier: Arc::clone(&self.verifier),
        }
    }
}

impl<V: TokenVerifier> BearerAuthLayer<V> {
    /// Protect a service with `policy`, verifying tokens using `verifier`.
    #[must_use]
    pub fn new(policy: AuthorizationPolicy, verifier: V) -> Self {
        Self {
            policy: Arc::new(policy),
            verifier: Arc::new(verifier),
        }
    }
}

impl<S, V> Layer<S> for BearerAuthLayer<V> {
    type Service = BearerAuthService<S, V>;

    fn layer(&self, inner: S) -> Self::Service {
        BearerAuthService {
            inner,
            policy: Arc::clone(&self.policy),
            verifier: Arc::clone(&self.verifier),
        }
    }
}

/// Tower service produced by [`BearerAuthLayer`].
pub struct BearerAuthService<S, V> {
    inner: S,
    policy: Arc<AuthorizationPolicy>,
    verifier: Arc<V>,
}

impl<S: Clone, V> Clone for BearerAuthService<S, V> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            policy: Arc::clone(&self.policy),
            verifier: Arc::clone(&self.verifier),
        }
    }
}

impl<S, V, B, R> Service<Request<B>> for BearerAuthService<S, V>
where
    S: Service<Request<B>, Response = Response<R>> + Clone + Send + 'static,
    S::Future: Send + 'static,
    S::Error: Send + 'static,
    V: TokenVerifier,
    B: Send + 'static,
    R: Default + Send + 'static,
{
    type Response = Response<R>;
    type Error = S::Error;
    type Future =
        Pin<Box<dyn Future<Output = std::result::Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<std::result::Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        // Use the instance that was driven to readiness.
        let clone = self.inner.clone();
        let mut inner = std::mem::replace(&mut self.inner, clone);
        let policy = Arc::clone(&self.policy);
        let verifier = Arc::clone(&self.verifier);
        Box::pin(async move {
            let (mut parts, body) = request.into_parts();
            let decision = match bearer_token(&parts) {
                Credential::Missing => policy.missing_token(),
                Credential::Malformed => policy.invalid_token(),
                Credential::Token(token) => match verifier.verify(&token, &parts).await {
                    Ok(grant) => {
                        let decision = authorize(&policy, &grant);
                        if decision.allowed() {
                            parts.extensions.insert(grant);
                        }
                        decision
                    }
                    Err(_) => policy.invalid_token(),
                },
            };
            if decision.allowed() {
                inner.call(Request::from_parts(parts, body)).await
            } else {
                Ok(challenge(&decision))
            }
        })
    }
}

enum Credential {
    Missing,
    Malformed,
    Token(String),
}

fn bearer_token(parts: &http::request::Parts) -> Credential {
    // RFC 9700: never accept access tokens in URI query parameters.
    if parts.uri.query().is_some_and(|query| {
        query
            .split('&')
            .any(|pair| pair.split('=').next() == Some("access_token"))
    }) {
        return Credential::Malformed;
    }
    let mut values = parts.headers.get_all(header::AUTHORIZATION).iter();
    let Some(value) = values.next() else {
        return Credential::Missing;
    };
    if values.next().is_some() {
        return Credential::Malformed;
    }
    let Ok(value) = value.to_str() else {
        return Credential::Malformed;
    };
    let Some((scheme, token)) = value.split_once(' ') else {
        return Credential::Malformed;
    };
    if !scheme.eq_ignore_ascii_case("bearer") || !b64token(token) {
        return Credential::Malformed;
    }
    Credential::Token(token.to_owned())
}

/// RFC 6750 `b64token` syntax.
fn b64token(token: &str) -> bool {
    let body = token.trim_end_matches('=');
    !body.is_empty()
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
}

fn challenge<R: Default>(decision: &AuthorizationDecision) -> Response<R> {
    let mut response = Response::new(R::default());
    *response.status_mut() =
        StatusCode::from_u16(decision.status).unwrap_or(StatusCode::UNAUTHORIZED);
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(value) = decision
        .www_authenticate
        .as_deref()
        .and_then(|value| HeaderValue::from_str(value).ok())
    {
        headers.insert(header::WWW_AUTHENTICATE, value);
    }
    response
}

/// Path at which `metadata` must be served (RFC 9728 well-known path).
///
/// # Errors
/// Rejects invalid metadata.
pub fn metadata_path(metadata: &ProtectedResourceMetadata) -> Result<String> {
    let url = metadata.url()?;
    let rest = &url["https://".len()..];
    Ok(rest[rest.find('/').ok_or(Error::new("invalid_resource"))?..].to_owned())
}

/// A JSON `200` response publishing Protected Resource Metadata.
///
/// # Errors
/// Rejects invalid metadata.
pub fn metadata_response(metadata: &ProtectedResourceMetadata) -> Result<Response<String>> {
    metadata.validate()?;
    let body = serde_json::to_string(metadata).map_err(|_| Error::new("serialization"))?;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "public, max-age=3600")
        .body(body)
        .map_err(|_| Error::new("serialization"))
}

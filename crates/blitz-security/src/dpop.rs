//! Decoded `DPoP` (RFC 9449) proof structure and binding checks.
//!
//! The library checks the decoded header and claims only. Compact JWS
//! signature verification and `jti` replay tracking are host hooks
//! ([`DpopSignatureVerifier`], [`DpopReplayGuard`]) so that hosts use their
//! own audited JOSE library and shared replay store.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use blitz_protocol::{Error, Result, canonical_json, profile};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use std::future::Future;

/// Decoded `DPoP` proof JWT (header and claims; never the signature).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpopProof {
    /// JOSE header.
    pub header: DpopHeader,
    /// Proof claims.
    pub claims: DpopClaims,
}

/// `DPoP` JOSE header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpopHeader {
    /// Always `dpop+jwt`.
    pub typ: String,
    /// Asymmetric JWS algorithm.
    pub alg: String,
    /// Public JWK of the proof key.
    pub jwk: Map<String, Value>,
}

/// `DPoP` proof claims.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpopClaims {
    /// Unique proof identifier.
    pub jti: String,
    /// HTTP method.
    pub htm: String,
    /// HTTP target URI.
    pub htu: String,
    /// Issued-at time in Unix seconds.
    pub iat: u64,
    /// Access token hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ath: Option<String>,
    /// Server-provided nonce.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
}

impl DpopProof {
    /// Validate the decoded proof shape and decode it.
    ///
    /// # Errors
    /// Returns `invalid_dpop` for symmetric algorithms, private or
    /// malformed keys, missing claims or unexpected members.
    pub fn from_json(value: &Value) -> Result<Self> {
        profile::check("security", "DpopProofShape", value)
            .map_err(|_| Error::new("invalid_dpop"))?;
        serde_json::from_value(value.clone()).map_err(|_| Error::new("invalid_dpop"))
    }
}

/// What the resource server expects a proof to bind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DpopExpectation<'a> {
    /// Request method.
    pub method: &'a str,
    /// Request URI.
    pub url: &'a str,
    /// Current Unix time in seconds.
    pub now: u64,
    /// Maximum proof age in seconds.
    pub max_age_seconds: u64,
    /// Tolerated future clock skew in seconds.
    pub clock_skew_seconds: u64,
    /// Access token presented with the proof, binding `ath`.
    pub access_token: Option<&'a str>,
    /// Expected server-provided nonce.
    pub nonce: Option<&'a str>,
    /// Expected key thumbprint (`cnf.jkt` of the access token).
    pub jkt: Option<&'a str>,
}

impl<'a> DpopExpectation<'a> {
    /// Expectation with a 300 s maximum age and 60 s skew.
    #[must_use]
    pub const fn new(method: &'a str, url: &'a str, now: u64) -> Self {
        Self {
            method,
            url,
            now,
            max_age_seconds: 300,
            clock_skew_seconds: 60,
            access_token: None,
            nonce: None,
            jkt: None,
        }
    }
}

/// Host hook verifying the compact JWS signature with the embedded JWK.
pub trait DpopSignatureVerifier: Send + Sync {
    /// Verify the signature of `compact_jws`, whose decoded form is `proof`.
    fn verify(
        &self,
        compact_jws: &str,
        proof: &DpopProof,
    ) -> impl Future<Output = Result<()>> + Send;
}

/// Host hook recording proof identifiers until they expire.
pub trait DpopReplayGuard: Send + Sync {
    /// Atomically record `jti`; return `false` if it was already seen.
    fn check_and_store(&self, jti: &str, expires_at: u64) -> impl Future<Output = bool> + Send;
}

/// RFC 7638 JWK SHA-256 thumbprint (base64url, no padding).
///
/// # Errors
/// Returns `invalid_jwk` for unsupported key types or missing members.
pub fn jwk_thumbprint(jwk: &Map<String, Value>) -> Result<String> {
    let members: &[&str] = match jwk.get("kty").and_then(Value::as_str) {
        Some("EC") => &["crv", "kty", "x", "y"],
        Some("RSA") => &["e", "kty", "n"],
        Some("OKP") => &["crv", "kty", "x"],
        _ => return Err(Error::new("invalid_jwk")),
    };
    let mut required = Map::new();
    for &member in members {
        let value = jwk
            .get(member)
            .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            .ok_or(Error::new("invalid_jwk"))?;
        required.insert(member.to_owned(), value.clone());
    }
    let bytes = canonical_json(&Value::Object(required)).map_err(|_| Error::new("invalid_jwk"))?;
    Ok(URL_SAFE_NO_PAD.encode(Sha256::digest(&bytes)))
}

/// The `ath` claim value for an access token.
#[must_use]
pub fn access_token_hash(access_token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(access_token.as_bytes()))
}

fn without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

/// Validate a decoded proof's shape and its binding to the request.
///
/// # Errors
/// `invalid_dpop`, `dpop_method_mismatch`, `dpop_url_mismatch`,
/// `dpop_stale`, `dpop_ath_mismatch`, `dpop_nonce_mismatch` or
/// `dpop_key_mismatch`, checked in that order.
pub fn verify_dpop_binding(proof: &Value, expectation: &DpopExpectation<'_>) -> Result<DpopProof> {
    let proof = DpopProof::from_json(proof)?;
    let claims = &proof.claims;
    if claims.htm != expectation.method {
        return Err(Error::new("dpop_method_mismatch"));
    }
    if without_query(&claims.htu) != without_query(expectation.url) {
        return Err(Error::new("dpop_url_mismatch"));
    }
    if claims.iat
        > expectation
            .now
            .saturating_add(expectation.clock_skew_seconds)
        || claims.iat < expectation.now.saturating_sub(expectation.max_age_seconds)
    {
        return Err(Error::new("dpop_stale"));
    }
    if let Some(token) = expectation.access_token
        && claims.ath.as_deref() != Some(access_token_hash(token).as_str())
    {
        return Err(Error::new("dpop_ath_mismatch"));
    }
    if let Some(nonce) = expectation.nonce
        && claims.nonce.as_deref() != Some(nonce)
    {
        return Err(Error::new("dpop_nonce_mismatch"));
    }
    if let Some(jkt) = expectation.jkt
        && jwk_thumbprint(&proof.header.jwk)? != jkt
    {
        return Err(Error::new("dpop_key_mismatch"));
    }
    Ok(proof)
}

/// Full proof verification: binding checks, then the signature hook, then
/// the replay hook.
///
/// # Errors
/// Binding errors, `dpop_signature` when the signature hook fails, or
/// `dpop_replay` when the proof identifier was already used.
pub async fn verify_dpop(
    proof: &Value,
    compact_jws: &str,
    expectation: &DpopExpectation<'_>,
    signature: &impl DpopSignatureVerifier,
    replay: &impl DpopReplayGuard,
) -> Result<DpopProof> {
    let proof = verify_dpop_binding(proof, expectation)?;
    signature
        .verify(compact_jws, &proof)
        .await
        .map_err(|_| Error::new("dpop_signature"))?;
    let expires_at = proof.claims.iat.saturating_add(expectation.max_age_seconds);
    if !replay.check_and_store(&proof.claims.jti, expires_at).await {
        return Err(Error::new("dpop_replay"));
    }
    Ok(proof)
}

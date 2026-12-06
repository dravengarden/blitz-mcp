use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use blitz_protocol::{
    ContinuationToken, Error, MAX_SAFE_INTEGER, Result, compact_json, from_json, parse_json,
    profile, to_json,
};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use zeroize::Zeroizing;

type HmacSha256 = Hmac<Sha256>;
const DOMAIN: &[u8] = b"blitz-mrtr-v1\0";
const MAX_STATE_BYTES: usize = 48_000;

/// Identity and request binding recovered from verified continuation state.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinuationClaims {
    /// Whole authenticated authorization context, not a claimed client ID.
    pub principal: String,
    /// Original RPC method.
    pub method: String,
    /// Tool name or resource/prompt identity.
    pub name: String,
    /// Earliest valid time, in Unix milliseconds.
    pub issued_at_ms: u64,
    /// Exclusive expiry time, in Unix milliseconds.
    pub expires_at_ms: u64,
}

/// Identity and request method/name supplied by the current trusted context.
#[derive(Clone, Copy)]
pub struct RequestBinding<'a> {
    /// Authenticated authorization context.
    pub principal: &'a str,
    /// Current RPC method.
    pub method: &'a str,
    /// Current tool/prompt/resource name.
    pub name: &'a str,
}

/// Apply the released binding and time policy to already authenticated claims.
/// The authenticated flag must come from a trusted verification hook, not
/// from client input; use [`ContinuationCodec`] for a concrete HMAC verifier.
///
/// # Errors
/// Rejects unverified claims, expiry, future issuance or changed bindings.
pub fn verify_claims(
    claims: &ContinuationClaims,
    authenticated: bool,
    binding: RequestBinding<'_>,
    now_ms: u64,
) -> Result<()> {
    if !authenticated || profile::check("mrtr", "ContinuationClaims", &to_json(claims)?).is_err() {
        return Err(Error::new("invalid_continuation"));
    }
    if !(claims.issued_at_ms <= now_ms && now_ms < claims.expires_at_ms) {
        return Err(Error::new("expired_or_not_yet_valid"));
    }
    if claims.principal != binding.principal
        || claims.method != binding.method
        || claims.name != binding.name
    {
        return Err(Error::new("binding_mismatch"));
    }
    Ok(())
}

/// Application state and its authenticated binding.
/// The signed state is visible to a token holder: never put secrets in it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuationState {
    /// Lifetime and identity binding.
    pub claims: ContinuationClaims,
    /// Application-owned, JSON-serializable continuation state. Include the
    /// pending input schema and an argument fingerprint if needed by the tool.
    pub state: Value,
}

/// Versioned, base64url/HMAC-SHA256 stateless token codec. No session storage
/// is required. Keys must be generated and rotated by the host.
/// Signing supplies authenticity, not confidentiality or replay prevention.
pub struct ContinuationCodec {
    key: Zeroizing<Vec<u8>>,
    max_ttl_ms: u64,
}

impl ContinuationCodec {
    /// Configure a high-entropy key and maximum token lifetime.
    ///
    /// # Errors
    /// Rejects keys shorter than 32 bytes and invalid maximum lifetimes.
    pub fn new(key: Vec<u8>, max_ttl_ms: u64) -> Result<Self> {
        let key = Zeroizing::new(key);
        if key.len() < 32 || !(1..=MAX_SAFE_INTEGER).contains(&max_ttl_ms) {
            return Err(Error::new("invalid_continuation_config"));
        }
        Ok(Self { key, max_ttl_ms })
    }

    fn mac(&self) -> Result<HmacSha256> {
        let mut mac = HmacSha256::new_from_slice(&self.key)
            .map_err(|_| Error::new("invalid_continuation_config"))?;
        mac.update(DOMAIN);
        Ok(mac)
    }

    fn lifetime(&self, claims: &ContinuationClaims) -> Result<()> {
        let ttl = claims
            .expires_at_ms
            .checked_sub(claims.issued_at_ms)
            .ok_or(Error::new("invalid_continuation"))?;
        if ttl == 0 || ttl > self.max_ttl_ms {
            return Err(Error::new("invalid_continuation"));
        }
        Ok(())
    }

    /// Issue a signed token for a bounded lifetime and the given request.
    ///
    /// # Errors
    /// Rejects empty binding components, overlarge state or invalid lifetime.
    pub fn seal(&self, state: &ContinuationState) -> Result<ContinuationToken> {
        let claims = &state.claims;
        verify_claims(
            claims,
            true,
            RequestBinding {
                principal: &claims.principal,
                method: &claims.method,
                name: &claims.name,
            },
            claims.issued_at_ms,
        )?;
        self.lifetime(claims)?;
        let raw = compact_json(&to_json(state)?)?;
        if raw.len() > MAX_STATE_BYTES {
            return Err(Error::new("size_limit"));
        }
        let body = URL_SAFE_NO_PAD.encode(raw);
        let mut mac = self.mac()?;
        mac.update(body.as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        ContinuationToken::new(format!("v1.{body}.{signature}"))
    }

    /// Authenticate and decode the original state. Constant-time tag
    /// verification precedes any JSON parsing or claim trust.
    ///
    /// # Errors
    /// Rejects tampering, malformed tokens, changed bindings and expired state.
    pub fn open(
        &self,
        token: &ContinuationToken,
        binding: RequestBinding<'_>,
        now_ms: u64,
    ) -> Result<ContinuationState> {
        let invalid = Error::new("invalid_continuation");
        let (body, tag) = token
            .as_str()
            .strip_prefix("v1.")
            .and_then(|s| s.split_once('.'))
            .ok_or(invalid)?;
        let tag = URL_SAFE_NO_PAD.decode(tag).map_err(|_| invalid)?;
        let mut mac = self.mac()?;
        mac.update(body.as_bytes());
        mac.verify_slice(&tag).map_err(|_| invalid)?;
        let bytes = URL_SAFE_NO_PAD.decode(body).map_err(|_| invalid)?;
        let state: ContinuationState =
            from_json(parse_json(&bytes, MAX_STATE_BYTES).map_err(|_| invalid)?)
                .map_err(|_| invalid)?;
        self.lifetime(&state.claims)?;
        verify_claims(&state.claims, true, binding, now_ms)?;
        Ok(state)
    }
}

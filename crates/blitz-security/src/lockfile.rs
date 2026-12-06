//! Client-side SHA-256 lockfile pinning of server-provided instructions.
//!
//! Each pin is the SHA-256 digest of the `blitz-conformance-json-v1`
//! canonical form of a snapshot: the `tools/list` result, the SEP-2127
//! Server Card, or a SEP-2640 skill entry. Verification fails closed on any
//! changed, missing or unexpected pin and never refreshes a pin by itself.

use blitz_protocol::{Error, Result, Sha256Digest, canonical_json, profile};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Pin key for the canonical `tools/list` result.
pub const TOOLS_LIST_PIN: &str = "tools/list";
/// Pin key for the SEP-2127 Server Card.
pub const SERVER_CARD_PIN: &str = "server-card";
/// Pin key for a SEP-2640 skill manifest entry.
pub const SKILLS_MANIFEST_PIN: &str = "skills/manifest";

/// Version 1 lockfile: pin key to `sha256:` digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lockfile {
    /// Always 1.
    pub version: u8,
    /// Pins by key.
    pub pins: BTreeMap<String, Sha256Digest>,
}

/// Result of verifying snapshots against a lockfile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockfileVerification {
    /// Every pin matches exactly.
    Verified,
    /// Keys whose pin is missing, unexpected or different, sorted.
    Mismatch(Vec<String>),
}

impl LockfileVerification {
    /// Whether all pins matched.
    #[must_use]
    pub const fn is_verified(&self) -> bool {
        matches!(self, Self::Verified)
    }

    /// Convert to a result.
    ///
    /// # Errors
    /// Returns `digest_mismatch` unless verified.
    pub fn into_result(self) -> Result<()> {
        match self {
            Self::Verified => Ok(()),
            Self::Mismatch(_) => Err(Error::new("digest_mismatch")),
        }
    }
}

/// SHA-256 digest of a snapshot's canonical JSON.
///
/// # Errors
/// Rejects values outside the canonical JSON subset.
pub fn snapshot_digest(snapshot: &Value) -> Result<Sha256Digest> {
    Ok(Sha256Digest::of(&canonical_json(snapshot)?))
}

impl Lockfile {
    /// Pin every snapshot.
    ///
    /// # Errors
    /// Rejects snapshots outside the canonical JSON subset.
    pub fn create<'a>(snapshots: impl IntoIterator<Item = (&'a str, &'a Value)>) -> Result<Self> {
        let pins = snapshots
            .into_iter()
            .map(|(key, value)| Ok((key.to_owned(), snapshot_digest(value)?)))
            .collect::<Result<_>>()?;
        Ok(Self { version: 1, pins })
    }

    /// Decode and validate a lockfile document.
    ///
    /// # Errors
    /// Returns `invalid_lockfile` for any other version or shape.
    pub fn from_json(value: &Value) -> Result<Self> {
        profile::check("security", "Lockfile", value)
            .map_err(|_| Error::new("invalid_lockfile"))?;
        serde_json::from_value(value.clone()).map_err(|_| Error::new("invalid_lockfile"))
    }

    /// Verify one snapshot incrementally.
    ///
    /// # Errors
    /// Returns `digest_mismatch` for a missing pin, a non-canonical snapshot
    /// or a different digest.
    pub fn verify_snapshot(&self, key: &str, snapshot: &Value) -> Result<()> {
        match (self.pins.get(key), snapshot_digest(snapshot)) {
            (Some(pin), Ok(actual)) if *pin == actual => Ok(()),
            _ => Err(Error::new("digest_mismatch")),
        }
    }

    /// Verify a complete set of snapshots.
    #[must_use]
    pub fn verify<'a>(
        &self,
        snapshots: impl IntoIterator<Item = (&'a str, &'a Value)>,
    ) -> LockfileVerification {
        let actual: BTreeMap<&str, Option<Sha256Digest>> = snapshots
            .into_iter()
            .map(|(key, value)| (key, snapshot_digest(value).ok()))
            .collect();
        let keys: BTreeSet<&str> = self
            .pins
            .keys()
            .map(String::as_str)
            .chain(actual.keys().copied())
            .collect();
        let changed: Vec<String> = keys
            .into_iter()
            .filter(|key| match (self.pins.get(*key), actual.get(key)) {
                (Some(pin), Some(Some(digest))) => pin != digest,
                _ => true,
            })
            .map(str::to_owned)
            .collect();
        if changed.is_empty() {
            LockfileVerification::Verified
        } else {
            LockfileVerification::Mismatch(changed)
        }
    }
}

/// Validate a lockfile document and verify a JSON object of snapshots.
///
/// # Errors
/// Returns `invalid_lockfile` for malformed lockfiles and `invalid_snapshots`
/// when snapshots are not a JSON object.
pub fn verify_lockfile(lockfile: &Value, snapshots: &Value) -> Result<LockfileVerification> {
    let lockfile = Lockfile::from_json(lockfile)?;
    let snapshots = snapshots
        .as_object()
        .ok_or(Error::new("invalid_snapshots"))?;
    Ok(lockfile.verify(snapshots.iter().map(|(k, v)| (k.as_str(), v))))
}

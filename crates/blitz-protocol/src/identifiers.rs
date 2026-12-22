//! Validated identifiers at the application boundary.

use std::fmt::Write as _;

use crate::{Error, Result};
use fluent_uri::Uri;
use percent_encoding::percent_decode_str;
use rmcp::model::RequestId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{fmt, str::FromStr};

macro_rules! identifier {
    ($name:ident, $description:literal, $check:expr, $error:literal) => {
        #[doc = $description]
        #[derive(
            Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
        )]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            /// Validate and own the input.
            ///
            /// # Errors
            /// Returns an error if the identifier is malformed.
            pub fn new(value: impl Into<String>) -> Result<Self> {
                let value = value.into();
                if ($check)(&value) {
                    Ok(Self(value))
                } else {
                    Err(Error::new($error))
                }
            }

            /// Borrow the wire representation.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// Consume the identifier into its wire representation.
            #[must_use]
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = Error;
            fn try_from(value: String) -> Result<Self> {
                Self::new(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl FromStr for $name {
            type Err = Error;
            fn from_str(value: &str) -> Result<Self> {
                Self::new(value)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                // Identifiers may carry tenant or opaque continuation state.
                f.write_str(concat!(stringify!($name), "(..)"))
            }
        }
    };
}

fn valid_resource_uri(uri: &str) -> bool {
    !uri.is_empty() && uri.len() <= 8192 && Uri::parse(uri).is_ok()
}

/// Whether a decoded relative path contains only ordinary nonempty segments.
#[must_use]
pub fn safe_relative(path: &str) -> bool {
    !path.contains(['\\', '\0']) && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn valid_skill_uri(uri: &str) -> bool {
    valid_resource_uri(uri)
        && uri.strip_prefix("skill://").is_some_and(|path| {
            path.ends_with("/SKILL.md")
                && !path.contains(['?', '#'])
                && percent_decode_str(path)
                    .decode_utf8()
                    .is_ok_and(|path| safe_relative(&path))
        })
}

fn valid_digest(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

identifier!(
    ResourceUri,
    "An absolute, syntactically valid resource URI.",
    valid_resource_uri,
    "invalid_uri"
);
identifier!(
    SkillUri,
    "URI identifying a skill's SKILL.md entrypoint.",
    valid_skill_uri,
    "invalid_skill_uri"
);
identifier!(
    Sha256Digest,
    "A lowercase sha256: digest of raw bytes.",
    valid_digest,
    "invalid_digest"
);
identifier!(
    ContinuationToken,
    "Opaque, bounded MRTR continuation state; it is not authenticated until opened.",
    |token: &str| !token.is_empty()
        && token.len() <= 65_536
        && !token.chars().any(char::is_control),
    "invalid_continuation"
);
identifier!(
    TaskId,
    "Opaque, non-empty task identifier.",
    |id: &str| !id.is_empty() && id.len() <= 1024 && !id.chars().any(char::is_control),
    "invalid_task_id"
);

impl Sha256Digest {
    /// Compute the digest of raw bytes.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        let mut digest = String::from("sha256:");
        for byte in Sha256::digest(bytes) {
            // Writing to a String cannot fail.
            let _ = write!(digest, "{byte:02x}");
        }
        Self(digest)
    }
}

/// Subscription identifier: the original JSON-RPC request ID, string or int53.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "RequestId", into = "RequestId")]
pub struct SubscriptionId(RequestId);

impl SubscriptionId {
    /// Validate an SDK request ID.
    ///
    /// # Errors
    /// Rejects integers outside the interoperable range.
    pub fn new(id: RequestId) -> Result<Self> {
        if let RequestId::Number(n) = id
            && n.unsigned_abs() > crate::MAX_SAFE_INTEGER
        {
            return Err(Error::new("invalid_subscription_id"));
        }
        Ok(Self(id))
    }

    /// Borrow the original JSON-RPC request ID.
    #[must_use]
    pub fn request_id(&self) -> &RequestId {
        &self.0
    }
}

impl TryFrom<RequestId> for SubscriptionId {
    type Error = Error;
    fn try_from(id: RequestId) -> Result<Self> {
        Self::new(id)
    }
}

impl From<SubscriptionId> for RequestId {
    fn from(id: SubscriptionId) -> Self {
        id.0
    }
}

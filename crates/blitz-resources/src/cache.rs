use rmcp::model::CacheScope;
use serde::{Deserialize, Serialize};

/// A finite TTL and its authorization-context sharing policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheHint {
    /// Lifetime from receipt, in milliseconds.
    pub ttl_ms: u64,
    /// Sharing scope. A private result is bound to its original context.
    pub cache_scope: CacheScope,
}

impl CacheHint {
    /// Construct a cache hint with an interoperable integer bound.
    #[must_use]
    pub const fn new(ttl_ms: u64, cache_scope: CacheScope) -> Self {
        Self {
            ttl_ms: if ttl_ms > blitz_protocol::MAX_SAFE_INTEGER {
                blitz_protocol::MAX_SAFE_INTEGER
            } else {
                ttl_ms
            },
            cache_scope,
        }
    }

    /// Check freshness, including the authorization context for private data.
    #[must_use]
    pub fn is_fresh(
        self,
        received_at_ms: u64,
        now_ms: u64,
        cached_for: &str,
        principal: &str,
    ) -> bool {
        now_ms
            .checked_sub(received_at_ms)
            .is_some_and(|age| age < self.ttl_ms)
            && (self.cache_scope == CacheScope::Public || cached_for == principal)
    }

    /// Remaining lifetime at a given time. Clock reversal is stale.
    #[must_use]
    pub fn remaining(self, received_at_ms: u64, now_ms: u64) -> u64 {
        now_ms
            .checked_sub(received_at_ms)
            .map_or(0, |age| self.ttl_ms.saturating_sub(age))
    }
}

/// A cached value with an immutable receipt time and authorization context.
#[derive(Clone)]
pub struct CacheEntry<T> {
    value: T,
    hint: CacheHint,
    received_at_ms: u64,
    principal: String,
}

impl<T> CacheEntry<T> {
    /// Bind a response to its receipt time and trusted authorization context.
    #[must_use]
    pub fn new(
        value: T,
        hint: CacheHint,
        received_at_ms: u64,
        principal: impl Into<String>,
    ) -> Self {
        Self {
            value,
            hint,
            received_at_ms,
            principal: principal.into(),
        }
    }

    /// Borrow the response only while fresh and authorized.
    #[must_use]
    pub fn get(&self, now_ms: u64, principal: &str) -> Option<&T> {
        self.hint
            .is_fresh(self.received_at_ms, now_ms, &self.principal, principal)
            .then_some(&self.value)
    }

    pub(crate) const fn value_ref(&self) -> &T {
        &self.value
    }

    /// Remaining TTL, independent of caller authorization.
    #[must_use]
    pub fn remaining(&self, now_ms: u64) -> u64 {
        self.hint.remaining(self.received_at_ms, now_ms)
    }
}

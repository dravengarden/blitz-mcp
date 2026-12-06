use crate::{CacheEntry, CacheHint};
use blitz_protocol::{Error, ResourceUri, Result, ToolCall, compact_json, now_ms, to_json};
use rmcp::{
    ErrorData,
    model::{
        CallToolResponse, CallToolResult, ContentBlock, ReadResourceResult, Resource,
        ResourceContents,
    },
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tower::{Layer, Service};

/// Full serialized tool output and finite, caller-selected cache policy.
#[derive(Clone)]
pub struct OverflowPayload {
    text: String,
    is_error: Option<bool>,
    hint: CacheHint,
}

impl OverflowPayload {
    /// Number of canonical compact JSON bytes in the original result.
    #[must_use]
    pub fn size(&self) -> usize {
        self.text.len()
    }

    /// Exact stored JSON content.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Cache hint for the stored payload.
    #[must_use]
    pub const fn hint(&self) -> CacheHint {
        self.hint
    }

    /// Construct the compact, ordinary tool result containing a `resource_link`.
    #[must_use]
    pub fn link(&self, uri: &ResourceUri) -> CallToolResult {
        let mut result = CallToolResult::default();
        result.content = vec![ContentBlock::resource_link(
            Resource::new(uri.as_str(), "Full result")
                .with_mime_type("application/json")
                .with_size(self.size() as u64),
        )];
        result.structured_content = Some(json!({"overflow":true,"sizeBytes":self.size()}));
        result.is_error = self.is_error;
        result
    }

    /// Construct the stored resources/read result; the store may reduce TTL
    /// as the entry ages.
    #[must_use]
    pub fn resource(&self, uri: &ResourceUri) -> ReadResourceResult {
        ReadResourceResult::new(vec![
            ResourceContents::text(&self.text, uri.as_str()).with_mime_type("application/json"),
        ])
        .with_ttl_ms(self.hint.ttl_ms)
        .with_cache_scope(self.hint.cache_scope)
    }
}

/// Overflow admission policy over complete tool results.
#[derive(Clone, Copy)]
pub struct OverflowPolicy {
    threshold_bytes: usize,
    hint: CacheHint,
}

impl OverflowPolicy {
    /// Configure the inclusive inline byte limit and stored result policy.
    #[must_use]
    pub const fn new(threshold_bytes: usize, hint: CacheHint) -> Self {
        Self {
            threshold_bytes,
            hint,
        }
    }

    /// Measure the full compact result; inline output at the exact threshold.
    ///
    /// # Errors
    /// Rejects serialization failure or a zero TTL when overflow is required.
    pub fn plan(self, result: &CallToolResult) -> Result<Option<OverflowPayload>> {
        let wire = to_json(result)?;
        blitz_protocol::profile::check("core", "CallToolResult", &wire)?;
        let bytes = compact_json(&wire)?;
        if bytes.len() <= self.threshold_bytes {
            return Ok(None);
        }
        if self.hint.ttl_ms == 0 {
            return Err(Error::new("invalid_ttl"));
        }
        let text = String::from_utf8(bytes).map_err(|_| Error::new("serialization"))?;
        Ok(Some(OverflowPayload {
            text,
            is_error: result.is_error,
            hint: self.hint,
        }))
    }

    /// Store before returning a link. Storage failure never emits a dangling
    /// `resource_link`. MRTR/task results should bypass this complete-result policy.
    ///
    /// # Errors
    /// Returns an error on serialization or storage failure.
    pub fn apply(
        self,
        result: CallToolResult,
        store: &dyn OverflowStore,
        principal: &str,
        now_ms: u64,
    ) -> Result<CallToolResult> {
        let Some(payload) = self.plan(&result)? else {
            return Ok(result);
        };
        let uri = store.put(&payload, principal, now_ms)?;
        Ok(payload.link(&uri))
    }
}

/// Pluggable bounded store for ephemeral large outputs. Implementations must
/// enforce TTL and private-context access checks on reads.
pub trait OverflowStore: Send + Sync {
    /// Store a complete payload and return its resource URI.
    ///
    /// # Errors
    /// Returns an error if the payload cannot be durably admitted for its TTL.
    fn put(&self, payload: &OverflowPayload, principal: &str, now_ms: u64) -> Result<ResourceUri>;

    /// Read a visible, unexpired payload.
    ///
    /// # Errors
    /// Returns `not_found` for expired, hidden or missing entries.
    fn read(&self, uri: &ResourceUri, principal: &str, now_ms: u64) -> Result<ReadResourceResult>;
}

/// In-memory ephemeral store with both entry-count and total-byte bounds.
pub struct MemoryOverflowStore {
    root: ResourceUri,
    max_entries: usize,
    max_bytes: usize,
    entries: Mutex<BTreeMap<ResourceUri, CacheEntry<OverflowPayload>>>,
}

impl MemoryOverflowStore {
    /// Configure the URI namespace and capacity; no background tasks are
    /// started. Expired entries are removed before subsequent writes/reads.
    ///
    /// # Errors
    /// Rejects zero capacity or an unsuitable URI root.
    pub fn new(root: ResourceUri, max_entries: usize, max_bytes: usize) -> Result<Self> {
        if root.as_str().contains(['?', '#']) || max_entries == 0 || max_bytes == 0 {
            return Err(Error::new("invalid_store"));
        }
        ResourceUri::new(format!("{}/sample", root.as_str().trim_end_matches('/')))?;
        Ok(Self {
            root,
            max_entries,
            max_bytes,
            entries: Mutex::new(BTreeMap::new()),
        })
    }
}

impl OverflowStore for MemoryOverflowStore {
    fn put(&self, payload: &OverflowPayload, principal: &str, now_ms: u64) -> Result<ResourceUri> {
        let mut entries = self.entries.lock().map_err(|_| Error::new("storage"))?;
        entries.retain(|_, entry| entry.remaining(now_ms) > 0);
        // Count retained bytes independently of caller authorization.
        let bytes = entries
            .values()
            .fold(0usize, |sum, entry| sum.saturating_add(entry.value_size()));
        if entries.len() >= self.max_entries
            || bytes.saturating_add(payload.size()) > self.max_bytes
            || payload.hint.ttl_ms == 0
        {
            return Err(Error::new("store_full"));
        }
        let uri = ResourceUri::new(format!(
            "{}/{}",
            self.root.as_str().trim_end_matches('/'),
            uuid::Uuid::new_v4()
        ))?;
        if entries.contains_key(&uri) {
            return Err(Error::new("storage"));
        }
        entries.insert(
            uri.clone(),
            CacheEntry::new(payload.clone(), payload.hint, now_ms, principal),
        );
        Ok(uri)
    }

    fn read(&self, uri: &ResourceUri, principal: &str, now_ms: u64) -> Result<ReadResourceResult> {
        let mut entries = self.entries.lock().map_err(|_| Error::new("storage"))?;
        entries.retain(|_, entry| entry.remaining(now_ms) > 0);
        let entry = entries.get(uri).ok_or(Error::new("not_found"))?;
        let payload = entry
            .get(now_ms, principal)
            .ok_or(Error::new("not_found"))?;
        Ok(payload.resource(uri).with_ttl_ms(entry.remaining(now_ms)))
    }
}

impl CacheEntry<OverflowPayload> {
    fn value_size(&self) -> usize {
        self.value_ref().size()
    }
}

/// Tower layer spilling complete tool results above the byte threshold to a
/// supplied ephemeral store. Alternate result types are passed through.
#[derive(Clone)]
pub struct OverflowLayer {
    policy: OverflowPolicy,
    store: Arc<dyn OverflowStore>,
}

impl OverflowLayer {
    /// Compose overflow around any Tower `ToolCall` service.
    #[must_use]
    pub fn new(policy: OverflowPolicy, store: Arc<dyn OverflowStore>) -> Self {
        Self { policy, store }
    }
}

impl<S> Layer<S> for OverflowLayer {
    type Service = OverflowService<S>;
    fn layer(&self, inner: S) -> Self::Service {
        OverflowService {
            inner,
            policy: self.policy,
            store: Arc::clone(&self.store),
        }
    }
}

/// Tower service produced by [`OverflowLayer`].
#[derive(Clone)]
pub struct OverflowService<S> {
    inner: S,
    policy: OverflowPolicy,
    store: Arc<dyn OverflowStore>,
}

impl<S> Service<ToolCall> for OverflowService<S>
where
    S: Service<ToolCall, Response = CallToolResponse, Error = ErrorData>,
    S::Future: Send + 'static,
{
    type Response = CallToolResponse;
    type Error = ErrorData;
    type Future =
        Pin<Box<dyn Future<Output = std::result::Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<std::result::Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }
    fn call(&mut self, request: ToolCall) -> Self::Future {
        let principal = request.principal.clone();
        let future = self.inner.call(request);
        let policy = self.policy;
        let store = Arc::clone(&self.store);
        Box::pin(async move {
            match future.await? {
                CallToolResponse::Complete(result) => Ok(policy
                    .apply(result, store.as_ref(), &principal, now_ms()?)?
                    .into()),
                other => Ok(other),
            }
        })
    }
}

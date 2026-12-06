use blitz_observability::TraceContext;
use blitz_protocol::{Error, ResourceUri};
use rmcp::{ServiceError, service::ClientInitializeError};
use std::{fmt, time::Duration};

/// A client failure. SDK errors are preserved for programmatic handling,
/// but Debug/Display deliberately do not print untrusted RPC payloads.
pub enum ClientError {
    /// A local profile, integrity or policy refusal.
    Policy(Error),
    /// An SDK request/transport error.
    Rpc(Box<ServiceError>),
    /// A discovery/startup transport error.
    Connect(Box<ClientInitializeError>),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Policy(error) => error.fmt(f),
            Self::Rpc(_) => f.write_str("rpc_error"),
            Self::Connect(_) => f.write_str("discovery_failed"),
        }
    }
}
impl fmt::Debug for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
impl std::error::Error for ClientError {}
impl From<Error> for ClientError {
    fn from(error: Error) -> Self {
        Self::Policy(error)
    }
}
impl From<ServiceError> for ClientError {
    fn from(error: ServiceError) -> Self {
        Self::Rpc(Box::new(error))
    }
}
impl From<ClientInitializeError> for ClientError {
    fn from(error: ClientInitializeError) -> Self {
        Self::Connect(Box::new(error))
    }
}

/// Result of a composed client operation.
pub type Result<T> = std::result::Result<T, ClientError>;

/// Per-endpoint client options. The host must ensure that the transport's
/// authenticated context agrees with the configured principal.
pub struct ClientOptions {
    /// Stable endpoint origin used for approvals. Never infer it from a link.
    pub origin: ResourceUri,
    /// Whole authorization context, used for private cache entries.
    pub principal: String,
    /// Maximum number of cached responses; zero disables local caching.
    pub cache_entries: usize,
    /// Maximum serialized size of one cache entry/read result.
    pub max_response_bytes: usize,
    /// Inclusive total tool schema budget per catalog page.
    pub schema_budget_bytes: usize,
    /// Timeout for individual RPCs and initial discovery.
    pub timeout: Duration,
    /// Maximum number of elicitation retries.
    pub mrtr_rounds: usize,
    /// Optional W3C carrier injected on ordinary RPC requests.
    pub trace: Option<TraceContext>,
}

impl ClientOptions {
    /// Configure a client for one origin and authorization context.
    #[must_use]
    pub fn new(origin: ResourceUri, principal: impl Into<String>) -> Self {
        Self {
            origin,
            principal: principal.into(),
            cache_entries: 128,
            max_response_bytes: 16 * 1024 * 1024,
            schema_budget_bytes: 256 * 1024,
            timeout: Duration::from_secs(30),
            mrtr_rounds: 10,
            trace: None,
        }
    }
}

use crate::CodeActFailure;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

/// The answer to one SDK call.
pub type SdkResult = Result<Value, Box<CodeActFailure>>;
type SdkFuture = Pin<Box<dyn Future<Output = SdkResult> + Send>>;

/// The only capability of a program. The host validates and counts each call.
#[derive(Clone)]
pub struct Sdk(Arc<dyn Fn(String, Value) -> SdkFuture + Send + Sync>);

impl Sdk {
    pub(crate) fn new<R>(call: impl Fn(String, Value) -> R + Send + Sync + 'static) -> Self
    where
        R: Future<Output = SdkResult> + Send + 'static,
    {
        Self(Arc::new(move |symbol, args| Box::pin(call(symbol, args))))
    }

    /// Call a function such as `sdk.notes.search`; `null` arguments mean none.
    ///
    /// # Errors
    /// Returns the failure that the program should see as a rejected promise.
    pub async fn call(&self, symbol: String, args: Value) -> SdkResult {
        (self.0)(symbol, args).await
    }
}

/// One checked program and the limits that hold for it.
pub struct RunnerRequest {
    /// JavaScript body of an async function, which ends with a `return`.
    pub source: String,
    /// The global that holds the SDK.
    pub root: String,
    /// Names of the only functions that may be bound. All are read-only.
    pub bindings: BTreeMap<String, BTreeSet<String>>,
    /// For runners that can also enforce it themselves; the engine always does.
    pub timeout: Duration,
    /// See [`timeout`](Self::timeout).
    pub max_calls: usize,
    /// See [`timeout`](Self::timeout). A runner must not buffer much more.
    pub max_result_bytes: usize,
    /// Stop and release everything when cancelled, for example at the deadline.
    pub stopped: CancellationToken,
    /// Dispatches the SDK calls of the program.
    pub sdk: Sdk,
}

/// Why a program has no result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunnerError {
    /// The program did not catch the failure of an SDK call.
    Sdk(Box<CodeActFailure>),
    /// The JavaScript engine refused the program.
    Syntax(String),
    /// The program threw; this is its message only.
    Runtime(String),
    /// The result exceeds the limit.
    ResultTooLarge,
    /// The program ended without a result.
    Crashed,
}

/// A running program.
pub type RunnerFuture = Pin<Box<dyn Future<Output = Result<Value, RunnerError>> + Send>>;

/// Execution boundary.
///
/// An implementation must give a program no host environment and no capability
/// other than [`Sdk`]. Its future must finish only after it has released the
/// resources of the program, because an admission slot is held until then.
pub trait Runner: Send + Sync {
    /// Run one program.
    fn run(&self, request: RunnerRequest) -> RunnerFuture;
}

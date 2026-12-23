use crate::{
    CodeActFailure, FailureFields, Language, MAX_PROGRAM_BYTES, Registry, Runner, RunnerError,
    RunnerRequest, Sdk, SdkResult, program::too_complex,
};
use blitz_protocol::{Error, compact_json};
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

/// Limits of an engine and of each program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeActLimits {
    /// Used when a request has no timeout.
    pub default_timeout: Duration,
    /// Longest timeout that a request may ask for.
    pub max_timeout: Duration,
    /// At most [`MAX_PROGRAM_BYTES`].
    pub max_code_bytes: usize,
    /// SDK calls per program; exceeding it ends the program.
    pub max_calls: usize,
    /// Hard limit on the returned JSON in either overflow mode.
    pub max_result_bytes: usize,
    /// Programs that may run at once, counted until their runner has finished.
    pub max_concurrent: usize,
    /// Requests that may wait for a slot; further ones fail at once with `busy`.
    pub max_queued: usize,
}

impl Default for CodeActLimits {
    fn default() -> Self {
        Self {
            default_timeout: Duration::from_secs(10),
            max_timeout: Duration::from_mins(1),
            max_code_bytes: MAX_PROGRAM_BYTES,
            max_calls: 16,
            max_result_bytes: 1024 * 1024,
            max_concurrent: 8,
            max_queued: 32,
        }
    }
}

impl CodeActLimits {
    fn check(&self) -> Result<(), Error> {
        let valid = self.default_timeout >= Duration::from_millis(1)
            && self.default_timeout <= self.max_timeout
            && (1..=MAX_PROGRAM_BYTES).contains(&self.max_code_bytes)
            && self.max_calls > 0
            && self.max_result_bytes > 0
            && (1..=Semaphore::MAX_PERMITS).contains(&self.max_concurrent);
        if valid {
            Ok(())
        } else {
            Err(Error::new("invalid_limits"))
        }
    }
}

/// Checks, admits and supervises programs, independently of a transport.
///
/// Share one instance across stateless requests, so that its limits apply to all
/// of them. It needs a Tokio runtime with time enabled.
pub struct CodeActEngine<C> {
    registry: Arc<Registry<C>>,
    runner: Arc<dyn Runner>,
    limits: CodeActLimits,
    slots: Arc<Semaphore>,
    queued: AtomicUsize,
}

impl<C: Clone + Send + Sync + 'static> CodeActEngine<C> {
    /// Combine an SDK with an execution boundary.
    ///
    /// # Errors
    /// Fails if a limit is zero, except for the queue, or out of range.
    pub fn new(
        registry: Registry<C>,
        runner: impl Runner + 'static,
        limits: CodeActLimits,
    ) -> Result<Self, Error> {
        limits.check()?;
        Ok(Self {
            registry: Arc::new(registry),
            runner: Arc::new(runner),
            limits,
            slots: Arc::new(Semaphore::new(limits.max_concurrent)),
            queued: AtomicUsize::new(0),
        })
    }

    /// The SDK that programs use.
    #[must_use]
    pub fn registry(&self) -> &Registry<C> {
        &self.registry
    }

    /// The limits in effect.
    #[must_use]
    pub const fn limits(&self) -> &CodeActLimits {
        &self.limits
    }

    /// Check and run one program. Dropping the future stops the program.
    ///
    /// A request waits for a slot for at most its own timeout, and then runs for
    /// at most as long. Checking the program in between has its own, fixed limit.
    ///
    /// # Errors
    /// Returns a failure that tells the model how to correct the program.
    pub async fn run(
        &self,
        code: &str,
        language: Language,
        timeout: Option<Duration>,
        context: C,
    ) -> Result<Value, Box<CodeActFailure>> {
        let limits = &self.limits;
        if code.trim().is_empty() {
            return Err(invalid_request("code is empty", "code"));
        }
        if code.len() > limits.max_code_bytes {
            let message = format!("code exceeds {} bytes", limits.max_code_bytes);
            return Err(invalid_request(&message, "code"));
        }
        let timeout = timeout.unwrap_or(limits.default_timeout);
        if timeout.is_zero() || timeout > limits.max_timeout {
            let message = format!(
                "timeout_ms must be an integer in 1..{}",
                limits.max_timeout.as_millis()
            );
            return Err(invalid_request(&message, "timeout_ms"));
        }
        let slot = self.admit(timeout).await?;
        // Holding the slot, so that the queue also bounds the waiting checks, and
        // a check whose request is gone still counts.
        let registry = Arc::clone(&self.registry);
        let code = code.to_owned();
        let (source, slot) =
            tokio::task::spawn_blocking(move || (registry.prepare(&code, language), slot))
                .await
                .map_err(|_| too_complex())?;
        let value = self.supervise(source?, timeout, context, slot).await?;
        match compact_json(&value) {
            Ok(text) if text.len() <= limits.max_result_bytes => Ok(value),
            Ok(_) => Err(self.too_large()),
            Err(_) => Err(fail(
                "runtime_error",
                "The program did not return JSON data",
                None,
            )),
        }
    }

    async fn admit(&self, wait: Duration) -> Result<OwnedSemaphorePermit, Box<CodeActFailure>> {
        let slots = || Arc::clone(&self.slots);
        // The semaphore is fair, so this does not overtake a waiting request.
        if let Ok(slot) = slots().try_acquire_owned() {
            return Ok(slot);
        }
        let busy = || {
            fail(
                "busy",
                "Too many programs are running",
                Some("Retry shortly."),
            )
        };
        let _place = Place::take(&self.queued, self.limits.max_queued).ok_or_else(busy)?;
        match timeout(wait, slots().acquire_owned()).await {
            Ok(Ok(slot)) => Ok(slot),
            _ => Err(busy()),
        }
    }

    /// Limits are enforced here rather than in the runner, so that they hold for
    /// every implementation, including one that ignores its cancellation token.
    async fn supervise(
        &self,
        source: String,
        timeout: Duration,
        context: C,
        slot: OwnedSemaphorePermit,
    ) -> Result<Value, Box<CodeActFailure>> {
        let stopped = CancellationToken::new();
        let _stop = stopped.clone().drop_guard();
        let (exceeded, mut call_limit) = mpsc::channel(1);
        let request = RunnerRequest {
            source,
            root: self.registry.root().into(),
            bindings: self.registry.bindings().clone(),
            timeout,
            max_calls: self.limits.max_calls,
            max_result_bytes: self.limits.max_result_bytes,
            stopped: stopped.clone(),
            sdk: self.sdk(context, stopped, exceeded),
        };
        let runner = Arc::clone(&self.runner);
        // A stopped program keeps its slot until the runner has let go of it.
        let running = tokio::spawn(async move {
            let result = runner.run(request).await;
            drop(slot);
            result
        });
        tokio::select! {
            biased;
            Some(failure) = call_limit.recv() => Err(failure),
            finished = running => match finished {
                Ok(result) => result.map_err(|error| self.explain(error)),
                Err(_) => Err(fail("runner_error", "The program runner failed", None)),
            },
            () = sleep(timeout) => Err(Box::new(CodeActFailure::new(
                "timeout",
                &format!("The program exceeded {} ms", timeout.as_millis()),
                FailureFields {
                    invalid_field: Some("timeout_ms".into()),
                    hint: Some(
                        "Narrow the query or issue independent calls with Promise.all.".into(),
                    ),
                    ..Default::default()
                },
            ))),
        }
    }

    fn sdk(
        &self,
        context: C,
        stopped: CancellationToken,
        exceeded: mpsc::Sender<Box<CodeActFailure>>,
    ) -> Sdk {
        let registry = Arc::clone(&self.registry);
        let max_calls = self.limits.max_calls;
        let calls = Arc::new(AtomicUsize::new(0));
        Sdk::new(move |symbol, args| {
            let registry = Arc::clone(&registry);
            let calls = Arc::clone(&calls);
            let (context, stopped, exceeded) = (context.clone(), stopped.clone(), exceeded.clone());
            async move {
                let ended = || -> SdkResult { Err(fail("aborted", "The program has ended", None)) };
                if stopped.is_cancelled() {
                    return ended();
                }
                if calls.fetch_add(1, Ordering::Relaxed) >= max_calls {
                    let failure = Box::new(CodeActFailure::new(
                        "call_limit",
                        &format!("The program exceeded {max_calls} SDK calls"),
                        FailureFields {
                            symbol: Some(symbol),
                            hint: Some("Use a broader query instead of one call per item.".into()),
                            ..Default::default()
                        },
                    ));
                    // Only the first one decides; the program ends with it.
                    let _ = exceeded.try_send(failure.clone());
                    return Err(failure);
                }
                tokio::select! {
                    biased;
                    () = stopped.cancelled() => ended(),
                    result = registry.invoke(&symbol, args, context) => result,
                }
            }
        })
    }

    fn explain(&self, error: RunnerError) -> Box<CodeActFailure> {
        match error {
            RunnerError::Sdk(failure) => failure,
            RunnerError::ResultTooLarge => self.too_large(),
            RunnerError::Syntax(message) => {
                fail("syntax_error", &message, Some(crate::program::BODY))
            }
            RunnerError::Crashed => fail(
                "runner_error",
                "The program ended without a result",
                Some("It may have exhausted memory; process less data."),
            ),
            // Reached through computed access, which the static check cannot see.
            RunnerError::Runtime(message) => match missing_function(&message, self.registry.root())
            {
                Some(symbol) => Box::new(self.registry.unknown_symbol(symbol)),
                None => fail(
                    "runtime_error",
                    &message,
                    Some("Check for null or missing fields and await every SDK call."),
                ),
            },
        }
    }

    fn too_large(&self) -> Box<CodeActFailure> {
        fail(
            "result_too_large",
            &format!("The result exceeds {} bytes", self.limits.max_result_bytes),
            Some("Return only the needed fields, filter, or aggregate in the program."),
        )
    }
}

/// A place in the queue, given back on drop.
struct Place<'a>(&'a AtomicUsize);

impl<'a> Place<'a> {
    fn take(queued: &'a AtomicUsize, max: usize) -> Option<Self> {
        queued
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < max).then_some(count + 1)
            })
            .ok()
            .map(|_| Self(queued))
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(crate) fn fail(code: &str, message: &str, hint: Option<&str>) -> Box<CodeActFailure> {
    Box::new(CodeActFailure::new(
        code,
        message,
        FailureFields {
            hint: hint.map(Into::into),
            ..Default::default()
        },
    ))
}

pub(crate) fn invalid_request(message: &str, field: &str) -> Box<CodeActFailure> {
    Box::new(CodeActFailure::new(
        "invalid_request",
        message,
        FailureFields {
            invalid_field: Some(field.into()),
            ..Default::default()
        },
    ))
}

/// `sdk.notes.send` in `TypeError: sdk.notes.send is not a function (line 1)`.
fn missing_function<'a>(message: &'a str, root: &str) -> Option<&'a str> {
    let (before, _) = message.split_once(" is not a function")?;
    let symbol = before
        .rsplit(|c: char| !c.is_ascii_alphanumeric() && !"_$.".contains(c))
        .next()?;
    let mut parts = symbol.split('.');
    (parts.next() == Some(root) && parts.clone().count() == 2 && parts.all(|part| !part.is_empty()))
        .then_some(symbol)
}

#[cfg(test)]
mod tests {
    use super::missing_function;

    #[test]
    fn finds_the_missing_sdk_function() {
        let find = |message| missing_function(message, "sdk");
        assert_eq!(
            find("TypeError: sdk.notes.send is not a function (line 1)"),
            Some("sdk.notes.send")
        );
        assert_eq!(find("TypeError: row.notes.send is not a function"), None);
        assert_eq!(find("TypeError: sdk.notes is not a function"), None);
        assert_eq!(
            find("TypeError: (intermediate value) is not a function"),
            None
        );
        assert_eq!(find("Error: sdk.notes.send"), None);
    }
}

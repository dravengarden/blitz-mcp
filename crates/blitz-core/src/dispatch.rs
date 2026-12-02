//! Sandbox-free portable dispatch types shared across `blitz-core`,
//! `blitz-sandbox`, `blitz-server`, and `blitz-mcp`.
//!
//! Moving these types into `blitz-core` enables true zero-sandbox `DirectOnly`
//! servers (`blitz-server` / `blitz-mcp` compiled without the `sandbox`
//! feature) while preserving identical authorization, scope, capacity, budget,
//! and settlement contracts across both direct and sandboxed execution paths.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::ingress::Canon;

/// Concurrent broker/direct dispatches plus unsettled backend work permits.
pub const MAX_CONNECTIONS: usize = 8;

/// Maximum captured guest console log bytes.
pub const MAX_LOGS: usize = 4096;

/// Error codes a handler may surface to callers; anything else is mapped to
/// `backend_error` so raw backend diagnostics never leak.
pub const HANDLER_CODES: &[&str] = &[
    "not_found",
    "invalid_argument",
    "permission_denied",
    "grant_stale",
    "cursor_invalid",
    "deadline_exceeded",
    "capacity",
    "result_too_large",
    "backend_error",
    "operation_conflict",
    "in_flight",
    "confirmation_required",
];

/// Map an arbitrary handler error code onto the allowlisted catalog codes.
pub fn sanitize_handler_code(code: &str) -> &'static str {
    HANDLER_CODES
        .iter()
        .copied()
        .find(|&allowed| allowed == code)
        .unwrap_or("backend_error")
}

/// Iteratively drop a `serde_json::Value` using an explicit heap stack so
/// rejecting an arbitrarily deep payload can never overflow the process stack.
pub fn drop_json_iteratively(v: Value) {
    let mut stack = vec![v];
    while let Some(cur) = stack.pop() {
        match cur {
            Value::Array(arr) => stack.extend(arr),
            Value::Object(map) => {
                for (_, val) in map {
                    stack.push(val);
                }
            }
            _ => {}
        }
    }
}

/// Runtime-wide or service-wide admission state: permits for live dispatches
/// and unsettled backend work, plus shared outstanding row/byte reservations
/// and the guaranteed expiries of `PendingUntil` work.
#[derive(Debug, Default)]
pub struct Capacity {
    permits: AtomicUsize,
    pending: Mutex<Vec<(Instant, u64, u64)>>,
    reserved_rows: Mutex<u64>,
    reserved_bytes: Mutex<u64>,
}

impl Capacity {
    /// Permits currently held (active dispatches plus unsettled work).
    pub fn in_use(&self) -> usize {
        self.permits.load(Ordering::SeqCst)
    }

    /// Release the permits and reserved row/byte budgets of pending work that
    /// has reached its expiry.
    pub fn sweep(&self) {
        let mut freed_rows = 0u64;
        let mut freed_bytes = 0u64;
        if let Ok(mut p) = self.pending.lock() {
            let now = Instant::now();
            let before = p.len();
            p.retain(|(until, rows, bytes)| {
                if *until > now {
                    true
                } else {
                    freed_rows = freed_rows.saturating_add(*rows);
                    freed_bytes = freed_bytes.saturating_add(*bytes);
                    false
                }
            });
            self.permits.fetch_sub(before - p.len(), Ordering::SeqCst);
        }
        if freed_rows > 0 || freed_bytes > 0 {
            self.release_budget(freed_rows, freed_bytes);
        }
    }

    /// Acquire one dispatch permit up to [`MAX_CONNECTIONS`].
    pub fn try_acquire(&self) -> bool {
        self.sweep();
        if self.permits.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            self.permits.fetch_sub(1, Ordering::SeqCst);
            return false;
        }
        true
    }

    /// Release one previously acquired dispatch permit.
    pub fn release(&self) {
        self.permits.fetch_sub(1, Ordering::SeqCst);
    }

    /// Reserve shared outstanding row & byte capacity across concurrent direct calls.
    pub fn try_reserve_budget(&self, rows: u64, bytes: u64, max_rows: u64, max_bytes: u64) -> bool {
        self.sweep();
        let Ok(mut r) = self.reserved_rows.lock() else {
            return false;
        };
        let Ok(mut b) = self.reserved_bytes.lock() else {
            return false;
        };
        if r.saturating_add(rows) > max_rows || b.saturating_add(bytes) > max_bytes {
            return false;
        }
        *r = r.saturating_add(rows);
        *b = b.saturating_add(bytes);
        true
    }

    /// Release previously reserved shared row & byte capacity.
    pub fn release_budget(&self, rows: u64, bytes: u64) {
        if let Ok(mut r) = self.reserved_rows.lock() {
            *r = r.saturating_sub(rows);
        }
        if let Ok(mut b) = self.reserved_bytes.lock() {
            *b = b.saturating_sub(bytes);
        }
    }

    /// Hold a permit until `until` (released by a later sweep).
    pub fn hold_until(&self, until: Instant) {
        self.hold_until_with_budget(until, 0, 0);
    }

    /// Hold a permit AND an existing `(rows, bytes)` budget reservation until
    /// `until` (released together by a later sweep).
    pub fn hold_until_with_budget(&self, until: Instant, rows: u64, bytes: u64) {
        match self.pending.lock() {
            Ok(mut p) => {
                self.permits.fetch_add(1, Ordering::SeqCst);
                p.push((until, rows, bytes));
            }
            // Without the expiry list the hold can never be released safely.
            Err(_) => self.hold_forever(),
        }
    }

    /// Hold a permit for the life of the service/runtime.
    pub fn hold_forever(&self) {
        self.permits.fetch_add(1, Ordering::SeqCst);
    }
}

/// Effective scope of one fresh grant decision, handed to the handler with the
/// call (for example `tenant:A`). The handler must bind its backend work to
/// this scope, not to state captured at discovery time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    pub scopes: Vec<String>,
}

/// Why the current grant does not admit a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The grant does not cover this operation or resource.
    PermissionDenied,
    /// The grant changed (for example was revoked) since discovery.
    GrantStale,
    /// The requested entity does not exist in the caller's scope.
    NotFound,
}

impl Refusal {
    /// The spec error code (`spec/errors.json`) surfaced to the caller.
    pub fn code(self) -> &'static str {
        match self {
            Refusal::PermissionDenied => "permission_denied",
            Refusal::GrantStale => "grant_stale",
            Refusal::NotFound => "not_found",
        }
    }
}

/// The authenticated session grant a call or run executes under. Every grant
/// decision is made for this grant and its scope is intersected with `scopes`,
/// so two sessions sharing a handler never share decisions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grant {
    /// Authenticated session identity the call/run belongs to.
    pub session: String,
    /// Grant revision the session held when the call/run started.
    pub revision: String,
    /// Scopes the grant covers; an empty grant admits nothing.
    pub scopes: Vec<String>,
}

/// Per-call limits handed to the integrator: exactly what was reserved, the
/// scope the grant decision for this call admitted, and the identity of the
/// grant that decision was made under (session and revision), so backend work
/// can be bound to (or re-checked against) exactly that grant.
pub struct CallContext {
    /// Covers queueing and all backend work for this call.
    pub deadline: Instant,
    pub max_rows: u64,
    pub max_bytes: u64,
    pub scope: Scope,
    /// [`Grant::session`] whose grant admitted this call.
    pub session: String,
    /// [`Grant::revision`] the admitting decision was made under.
    pub grant_revision: String,
}

#[derive(Debug, Clone)]
pub struct Output {
    pub value: Value,
    /// Rows the handler read to produce `value`.
    pub rows: u64,
    /// Backend bytes the handler read to produce `value`, including data it
    /// discarded (for example a paginator's lookahead row). The call is
    /// charged the larger of this and the encoded size of `value`.
    pub bytes_read: u64,
}

/// What is known about backend work after a failure.
pub enum Settlement {
    /// The work has completed or never started; `rows` were read and `bytes`
    /// of backend data were consumed (usage beyond the reservation is charged
    /// as overrun).
    Done { rows: u64, bytes: u64 },
    /// Work may still run but is guaranteed to have stopped by `until`; its
    /// usage is unknown, so the whole reservation is charged and the work
    /// stays outstanding until then.
    PendingUntil(Instant),
    /// No evidence: the whole reservation stays charged and the work stays
    /// outstanding for the life of the service/runtime.
    Unknown,
}

pub struct HandlerError {
    pub code: String,
    pub settlement: Settlement,
}

/// Integrator-provided read handler.
pub trait Handler: Send + Sync {
    /// Fresh grant decision for one call under `grant`, made after input
    /// validation and before any budget is reserved. Must reflect that
    /// session's current grant (revocations included), not discovery-time
    /// state, and should return by `deadline`. The returned scope is
    /// intersected with `grant.scopes`; an empty intersection denies. A panic
    /// is treated as `PermissionDenied` (fail-closed).
    fn authorize(
        &self,
        grant: &Grant,
        operation: &str,
        arguments: &Canon,
        deadline: Instant,
    ) -> Result<Scope, Refusal>;

    fn call(
        &self,
        operation: &str,
        arguments: &Canon,
        ctx: &CallContext,
    ) -> Result<Output, HandlerError>;
}

/// Transactional session for a composed staged-write program (`execute` with
/// `program` + `operation`).
pub trait WriteSession: Send + Sync {
    /// Handler serving read operations and staging write actions for this run.
    fn handler(&self) -> Arc<dyn Handler>;

    /// Atomically commit all staged mutations, re-checking the grant epoch.
    fn commit(&self, grant: &Grant, value: Value) -> Result<Value, HandlerError>;

    /// Discard all staged mutations and close the session.
    fn abort(&self, reason: &str);
}

/// Per-run / per-call execution limits.
#[derive(Debug, Clone)]
pub struct RunLimits {
    /// One absolute budget covering checking/compilation and execution.
    pub timeout: Duration,
    pub memory_bytes: u64,
    pub calls: u64,
    pub rows: u64,
    pub bytes: u64,
    pub max_output: usize,
    /// Maximum staged mutation calls admitted in one `StagedWrite` run.
    pub max_mutations: u32,
    /// Optional alias bound alongside `api` in guest program context.
    pub api_alias: Option<String>,
    /// When `true`, also expose top-level manifest namespaces alongside `api`.
    pub expose_top_level: bool,
}

impl Default for RunLimits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            memory_bytes: 512 << 20,
            calls: 16,
            rows: 10_000,
            bytes: 1 << 20,
            max_output: 16 * 1024,
            max_mutations: 8,
            api_alias: None,
            expose_top_level: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Body,
    Module,
}

impl Format {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "body" => Some(Self::Body),
            "module" => Some(Self::Module),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Value {
        value: Value,
        logs: Option<String>,
        calls: u64,
        bytes: u64,
        elapsed: Duration,
    },
    Error {
        code: String,
        path: Option<String>,
    },
    /// The write commit may have taken effect, or its settlement could not be
    /// proven aborted; callers MUST NOT record an aborted receipt or retry
    /// under a fresh operation ID.
    Unknown {
        code: String,
    },
    /// The write commit succeeded, but its returned payload exceeded the output
    /// ceiling. The server must persist a bounded committed receipt noting the
    /// omitted result rather than leaving the receipt pending forever.
    CommittedResultOmitted {
        code: String,
    },
}

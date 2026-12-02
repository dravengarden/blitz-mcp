//! Concurrent multi-slot pool of [`Runtime`] workers sharing one runtime-wide
//! backend [`Capacity`].
//!
//! Each slot runs an independent `blitz-supervisor` / `workerd` runtime so
//! concurrent `read` and staged `execute` programs run in parallel without
//! serializing behind a single global `Mutex<Runtime>`. If a slot's supervisor
//! becomes unhealthy, the slot is transparently replaced on checkin.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use blitz_manifest::Manifest;

use crate::broker::{Capacity, Grant, Handler};
use crate::runtime::{Format, Mode, Outcome, RunLimits, Runtime, Tools, WriteSession};

const MAX_POOL_SLOTS: usize = 16;

/// Configuration for [`RuntimePool`].
#[derive(Debug, Clone)]
pub struct PoolConfig {
    pub tools: Tools,
    pub run_root: PathBuf,
    pub mode: Mode,
    /// Number of warm worker slots (clamped to `1..=16`).
    pub slots: usize,
}

impl PoolConfig {
    pub fn new(tools: Tools, run_root: PathBuf, mode: Mode, slots: usize) -> Self {
        Self {
            tools,
            run_root,
            mode,
            slots: slots.clamp(1, MAX_POOL_SLOTS),
        }
    }
}

struct PoolState {
    idle: VecDeque<Runtime>,
    closed: bool,
}

/// Thread-safe concurrent pool of sandboxed [`Runtime`] slots.
pub struct RuntimePool {
    config: PoolConfig,
    capacity: Arc<Capacity>,
    state: Mutex<PoolState>,
    available: Condvar,
}

impl RuntimePool {
    /// Start a pool of `config.slots` warm sandbox runtimes (clamped to `1..=16`),
    /// each running inside its own `blitz-supervisor` and sharing one [`Capacity`].
    pub fn start(mut config: PoolConfig) -> Result<Self, String> {
        config.slots = config.slots.clamp(1, MAX_POOL_SLOTS);
        let capacity = Arc::new(Capacity::default());
        let mut idle = VecDeque::with_capacity(config.slots);
        for _ in 0..config.slots {
            let rt = Runtime::start_shared(
                config.tools.clone(),
                &config.run_root,
                config.mode,
                capacity.clone(),
            )?;
            idle.push_back(rt);
        }
        Ok(Self {
            config,
            capacity,
            state: Mutex::new(PoolState {
                idle,
                closed: false,
            }),
            available: Condvar::new(),
        })
    }

    /// Wrap a single already-started [`Runtime`] as a 1-slot pool.
    pub fn from_single(runtime: Runtime, config: PoolConfig) -> Self {
        let capacity = runtime.capacity();
        let mut idle = VecDeque::with_capacity(1);
        idle.push_back(runtime);
        Self {
            config: PoolConfig { slots: 1, ..config },
            capacity,
            state: Mutex::new(PoolState {
                idle,
                closed: false,
            }),
            available: Condvar::new(),
        }
    }

    pub fn slots(&self) -> usize {
        self.config.slots
    }

    pub fn capacity(&self) -> Arc<Capacity> {
        self.capacity.clone()
    }

    fn checkout(&self, wait_timeout: Duration) -> Result<Runtime, &'static str> {
        let deadline = Instant::now() + wait_timeout;
        let mut st = self.state.lock().map_err(|_| "runtime_unavailable")?;
        loop {
            if st.closed {
                return Err("runtime_unavailable");
            }
            if let Some(rt) = st.idle.pop_front() {
                return Ok(rt);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("capacity");
            }
            let (next, res) = self
                .available
                .wait_timeout(st, remaining)
                .map_err(|_| "runtime_unavailable")?;
            st = next;
            if res.timed_out() && st.idle.is_empty() {
                return Err("capacity");
            }
        }
    }

    fn checkin(&self, mut rt: Runtime) {
        if !rt.healthy()
            && let Ok(fresh) = Runtime::start_shared(
                self.config.tools.clone(),
                &self.config.run_root,
                self.config.mode,
                self.capacity.clone(),
            )
        {
            rt = fresh;
        }
        if let Ok(mut st) = self.state.lock()
            && !st.closed
        {
            st.idle.push_back(rt);
            self.available.notify_one();
        }
    }

    /// Run one read-only program on a pooled slot, deducting queue wait time
    /// from the program's wall-clock deadline.
    #[allow(clippy::too_many_arguments)]
    pub fn run_read(
        &self,
        program: &str,
        language: &str,
        format: Format,
        manifest: &Manifest,
        handler: Arc<dyn Handler>,
        grant: &Grant,
        limits: &RunLimits,
        cancel: Option<&AtomicBool>,
    ) -> Outcome {
        let started = Instant::now();
        let mut rt = match self.checkout(limits.timeout) {
            Ok(rt) => rt,
            Err(code) => {
                return Outcome::Error {
                    code: code.to_owned(),
                    path: None,
                };
            }
        };
        let mut effective = limits.clone();
        let waited = started.elapsed();
        if waited >= effective.timeout {
            self.checkin(rt);
            return Outcome::Error {
                code: "deadline_exceeded".to_owned(),
                path: None,
            };
        }
        effective.timeout -= waited;
        let outcome = rt.run_with_format_and_cancel(
            program, language, format, manifest, handler, grant, &effective, cancel,
        );
        self.checkin(rt);
        outcome
    }

    /// Run one composed staged-write program on a pooled slot under
    /// `ExecutionMode::StagedWrite`, committing atomically via `session` only
    /// on untainted, within-deadline completion.
    #[allow(clippy::too_many_arguments)]
    pub fn run_write(
        &self,
        program: &str,
        language: &str,
        format: Format,
        manifest: &Manifest,
        session: &dyn WriteSession,
        grant: &Grant,
        limits: &RunLimits,
        cancel: Option<&AtomicBool>,
    ) -> Outcome {
        struct SlotGuard<'a> {
            pool: &'a RuntimePool,
            rt: Option<Runtime>,
        }
        impl Drop for SlotGuard<'_> {
            fn drop(&mut self) {
                if let Some(rt) = self.rt.take() {
                    self.pool.checkin(rt);
                }
            }
        }
        let safe_abort = |reason: &str| -> Outcome {
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                session.abort(reason);
            }))
            .is_ok()
            {
                Outcome::Error {
                    code: reason.to_owned(),
                    path: None,
                }
            } else {
                Outcome::Unknown {
                    code: "outcome_unknown".into(),
                }
            }
        };

        let started = Instant::now();
        let rt = match self.checkout(limits.timeout) {
            Ok(rt) => rt,
            Err(code) => return safe_abort(code),
        };
        let mut slot = SlotGuard {
            pool: self,
            rt: Some(rt),
        };
        let mut effective = limits.clone();
        let waited = started.elapsed();
        if waited >= effective.timeout {
            return safe_abort("deadline_exceeded");
        }
        effective.timeout -= waited;
        slot.rt
            .as_mut()
            .expect("slot holds runtime")
            .run_write_program_with_cancel(
                program, language, format, manifest, session, grant, &effective, cancel,
            )
    }
}

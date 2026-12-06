use blitz_protocol::{Error, Result, TaskId, from_json, profile, to_json};
use chrono::{DateTime, SecondsFormat, Utc};
use rmcp::{
    ErrorData,
    model::{
        CallToolResult, ClientCapabilities, CreateTaskResult, DetailedTask, GetTaskResult,
        InputRequests, InputResponses, Task, TaskPayload, TaskStatus,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A transition in the task lifecycle, independent of storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleEvent {
    /// Polling observes, but never mutates, task state.
    Get,
    /// Request cooperative cancellation.
    Cancel,
    /// A worker has observed and acknowledged cancellation.
    CancelAck,
    /// Request additional input while working.
    RequestInput,
    /// Resume after receiving all outstanding inputs.
    Update {
        /// Whether all expected input IDs and payloads match.
        inputs_match: bool,
    },
    /// Complete work; completion may win the cancellation race.
    Complete,
    /// Fail with a JSON-RPC error.
    Fail,
}

/// Observable task lifecycle and pending cancellation bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lifecycle {
    /// Observable task status.
    pub status: TaskStatus,
    /// Whether cooperative cancellation has been requested.
    pub cancel_requested: bool,
}

impl Lifecycle {
    /// Apply an event atomically in memory; invalid events leave state
    /// unchanged, and completed/cancelled/failed states are immutable.
    pub fn apply(&mut self, event: LifecycleEvent) -> bool {
        if event == LifecycleEvent::Get {
            return true;
        }
        if self.status.is_terminal() {
            return false;
        }
        match event {
            LifecycleEvent::Cancel => self.cancel_requested = true,
            LifecycleEvent::CancelAck if self.cancel_requested => {
                self.status = TaskStatus::Cancelled;
            }
            LifecycleEvent::RequestInput
                if self.status == TaskStatus::Working && !self.cancel_requested =>
            {
                self.status = TaskStatus::InputRequired;
            }
            LifecycleEvent::Update { inputs_match: true }
                if self.status == TaskStatus::InputRequired && !self.cancel_requested =>
            {
                self.status = TaskStatus::Working;
            }
            LifecycleEvent::Complete if self.status == TaskStatus::Working => {
                self.status = TaskStatus::Completed;
            }
            LifecycleEvent::Fail => self.status = TaskStatus::Failed,
            _ => return false,
        }
        true
    }
}

/// Construct a flat task creation result only after negotiation and admission
/// to durable task storage (at least across RPC request lifetimes).
///
/// # Errors
/// Rejects missing client capability, unpersisted or malformed seed tasks.
pub fn create_task_result(
    client: &ClientCapabilities,
    task: &Task,
    durable: bool,
) -> Result<CreateTaskResult> {
    if !client.supports_tasks() {
        return Err(Error::new("missing_client_capability"));
    }
    if !durable {
        return Err(Error::new("task_not_durable"));
    }
    TaskId::new(&task.task_id)?;
    let result = CreateTaskResult::new(task.clone());
    profile::check("tasks", "CreateTaskResult", &to_json(&result)?)?;
    Ok(result)
}

/// Mutation of a stored task. A store applies these atomically.
pub enum TaskAction {
    /// Signal cooperative cancellation.
    Cancel,
    /// Worker acknowledges cancellation.
    CancelAck,
    /// Work pauses for outstanding form/URL requests.
    RequestInput(InputRequests),
    /// Client responds to all outstanding input requests.
    Update(InputResponses),
    /// Work completes with the original tool result.
    Complete(CallToolResult),
    /// Work fails with a JSON-RPC error.
    Fail(ErrorData),
}

fn timestamp(ms: u64) -> Result<String> {
    let ms = i64::try_from(ms).map_err(|_| Error::new("clock"))?;
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|date| date.to_rfc3339_opts(SecondsFormat::Millis, true))
        .ok_or(Error::new("clock"))
}

fn epoch_ms(timestamp: &str) -> Result<u64> {
    let timestamp =
        DateTime::parse_from_rfc3339(timestamp).map_err(|_| Error::new("invalid_task"))?;
    u64::try_from(timestamp.timestamp_millis()).map_err(|_| Error::new("invalid_task"))
}

/// Persistable record including private worker state, separate from the
/// public tasks/get response. Serialization is for trusted task storage.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskSnapshot {
    task: DetailedTask,
    cancel_requested: bool,
    used_input_ids: BTreeSet<String>,
    responses: Option<InputResponses>,
}

impl TaskSnapshot {
    /// Create a validated working task with bounded optional retention.
    ///
    /// # Errors
    /// Rejects invalid times, IDs or retention hints.
    pub fn new(
        id: TaskId,
        now_ms: u64,
        ttl_ms: Option<u64>,
        poll_interval_ms: Option<u64>,
    ) -> Result<Self> {
        let now = timestamp(now_ms)?;
        let mut task = Task::new(id.into_string(), TaskStatus::Working, &now, &now);
        task.ttl_ms = ttl_ms;
        task.poll_interval_ms = poll_interval_ms;
        profile::check("tasks", "Task", &to_json(&task)?)?;
        if ttl_ms == Some(0) {
            return Err(Error::new("invalid_ttl"));
        }
        Ok(Self {
            task: DetailedTask::new(task, TaskPayload::Working),
            cancel_requested: false,
            used_input_ids: BTreeSet::new(),
            responses: None,
        })
    }

    /// Validate a persisted snapshot before use.
    ///
    /// # Errors
    /// Rejects malformed task/payload state or invalid timestamps.
    pub fn validate(&self) -> Result<()> {
        profile::check("tasks", "DetailedTask", &to_json(&self.task)?)?;
        TaskId::new(&self.task.task.task_id)?;
        if self.task.status() != self.task.payload.status()
            || epoch_ms(&self.task.task.last_updated_at)? < epoch_ms(&self.task.task.created_at)?
        {
            return Err(Error::new("invalid_task"));
        }
        Ok(())
    }

    /// Current lifecycle including the cooperative cancellation marker.
    #[must_use]
    pub fn lifecycle(&self) -> Lifecycle {
        Lifecycle {
            status: self.task.status(),
            cancel_requested: self.cancel_requested,
        }
    }

    /// Current SDK task metadata and status-discriminated payload.
    #[must_use]
    pub const fn task(&self) -> &DetailedTask {
        &self.task
    }

    /// Last accepted input responses, for the worker after resumption.
    #[must_use]
    pub const fn responses(&self) -> Option<&InputResponses> {
        self.responses.as_ref()
    }

    /// Whether the task still falls inside its retention window.
    #[must_use]
    pub fn is_live(&self, now_ms: u64) -> bool {
        epoch_ms(&self.task.task.created_at)
            .ok()
            .and_then(|created| now_ms.checked_sub(created))
            .is_some_and(|age| self.task.task.ttl_ms.is_none_or(|ttl| age < ttl))
    }

    /// Build the ordinary poll response; private cancellation/worker state
    /// is not leaked into the protocol payload.
    #[must_use]
    pub fn poll(&self) -> GetTaskResult {
        GetTaskResult::new(self.task.clone())
    }

    /// Apply a mutation. Custom store adapters must call this inside a
    /// transaction and persist the new snapshot only on success.
    ///
    /// # Errors
    /// Rejects terminal/invalid transitions, expiry, reused input IDs,
    /// invalid input responses, malformed output and reversed timestamps.
    pub fn apply(&mut self, action: TaskAction, now_ms: u64) -> Result<()> {
        if !self.is_live(now_ms) {
            return Err(Error::new("not_found"));
        }
        if now_ms < epoch_ms(&self.task.task.last_updated_at)? {
            return Err(Error::new("clock"));
        }
        let mut lifecycle = self.lifecycle();
        let next = match action {
            TaskAction::Cancel => transition(
                &mut lifecycle,
                LifecycleEvent::Cancel,
                self.task.payload.clone(),
            )?,
            TaskAction::CancelAck => transition(
                &mut lifecycle,
                LifecycleEvent::CancelAck,
                TaskPayload::Cancelled,
            )?,
            TaskAction::RequestInput(requests) => {
                profile::check("mrtr", "InputRequests", &to_json(&requests)?)?;
                if requests.is_empty() || requests.keys().any(|id| self.used_input_ids.contains(id))
                {
                    return Err(Error::new("input_mismatch"));
                }
                transition(
                    &mut lifecycle,
                    LifecycleEvent::RequestInput,
                    TaskPayload::InputRequired {
                        input_requests: requests,
                    },
                )?
            }
            TaskAction::Update(responses) => {
                let TaskPayload::InputRequired { input_requests } = &self.task.payload else {
                    return Err(Error::new("invalid_transition"));
                };
                blitz_mrtr::validate_responses(input_requests, &responses)?;
                transition(
                    &mut lifecycle,
                    LifecycleEvent::Update { inputs_match: true },
                    TaskPayload::Working,
                )?;
                let mut next = self.clone();
                next.responses = Some(responses);
                next.set_payload(lifecycle, TaskPayload::Working, now_ms)?;
                *self = next;
                return Ok(());
            }
            TaskAction::Complete(result) => {
                let json = to_json(&result)?;
                profile::check("core", "CallToolResult", &json)?;
                transition(
                    &mut lifecycle,
                    LifecycleEvent::Complete,
                    TaskPayload::Completed {
                        result: from_json(json)?,
                    },
                )?
            }
            TaskAction::Fail(error) => {
                let json = to_json(&error)?;
                profile::check("core", "Error", &json)?;
                transition(
                    &mut lifecycle,
                    LifecycleEvent::Fail,
                    TaskPayload::Failed {
                        error: from_json(json)?,
                    },
                )?
            }
        };
        let mut updated = self.clone();
        if let TaskPayload::InputRequired { input_requests } = &next {
            updated
                .used_input_ids
                .extend(input_requests.keys().cloned());
            updated.responses = None;
        } else if lifecycle.status.is_terminal() {
            updated.responses = None;
        }
        updated.set_payload(lifecycle, next, now_ms)?;
        *self = updated;
        Ok(())
    }

    fn set_payload(
        &mut self,
        lifecycle: Lifecycle,
        payload: TaskPayload,
        now_ms: u64,
    ) -> Result<()> {
        let mut task = self.task.task.clone();
        task.last_updated_at = timestamp(now_ms)?;
        self.task = DetailedTask::new(task, payload);
        self.cancel_requested = lifecycle.cancel_requested;
        self.validate()
    }

    pub(crate) fn id(&self) -> &str {
        &self.task.task.task_id
    }
}

fn transition(
    lifecycle: &mut Lifecycle,
    event: LifecycleEvent,
    payload: TaskPayload,
) -> Result<TaskPayload> {
    if lifecycle.apply(event) {
        Ok(payload)
    } else {
        Err(Error::new("invalid_transition"))
    }
}

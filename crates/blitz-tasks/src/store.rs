use crate::{TaskAction, TaskSnapshot, create_task_result};
use blitz_protocol::{Error, Result, TaskId, compact_json, from_json, parse_json, to_json};
use rmcp::model::{ClientCapabilities, CreateTaskResult, GetTaskResult, InputResponses};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Atomic task storage interface. All lookups are scoped to the host-provided
/// authenticated principal, and expired tasks are indistinguishable from
/// missing tasks. Implementations must serialize concurrent transitions.
pub trait TaskStore: Send + Sync {
    /// Persist a validated working seed task before exposing its handle.
    ///
    /// # Errors
    /// Rejects duplicate IDs, invalid records or storage/admission failures.
    fn insert(&self, principal: &str, task: TaskSnapshot, now_ms: u64) -> Result<()>;

    /// Retrieve the current visible task record.
    ///
    /// # Errors
    /// Returns `not_found` for expired, hidden or absent tasks.
    fn get(&self, principal: &str, id: &TaskId, now_ms: u64) -> Result<TaskSnapshot>;

    /// Atomically read, apply and persist a transition.
    ///
    /// # Errors
    /// Rejects invalid or unauthorized transitions and storage errors.
    fn apply(
        &self,
        principal: &str,
        id: &TaskId,
        action: TaskAction,
        now_ms: u64,
    ) -> Result<TaskSnapshot>;
}

/// Thread-safe in-memory task storage with bounded admission. Records survive
/// individual requests but not a process restart.
pub struct MemoryTaskStore {
    max_tasks: usize,
    tasks: Mutex<BTreeMap<String, (String, TaskSnapshot)>>,
}

impl MemoryTaskStore {
    /// Configure a maximum number of live records.
    #[must_use]
    pub fn new(max_tasks: usize) -> Self {
        Self {
            max_tasks,
            tasks: Mutex::new(BTreeMap::new()),
        }
    }
}

fn check_seed(task: &TaskSnapshot, principal: &str, now_ms: u64) -> Result<()> {
    task.validate()?;
    if principal.is_empty()
        || task.lifecycle().status != rmcp::model::TaskStatus::Working
        || !task.is_live(now_ms)
    {
        return Err(Error::new("invalid_task"));
    }
    Ok(())
}

impl TaskStore for MemoryTaskStore {
    fn insert(&self, principal: &str, task: TaskSnapshot, now_ms: u64) -> Result<()> {
        check_seed(&task, principal, now_ms)?;
        encode(&task)?;
        let mut tasks = self.tasks.lock().map_err(|_| Error::new("storage"))?;
        tasks.retain(|_, (_, task)| task.is_live(now_ms));
        if tasks.contains_key(task.id()) {
            return Err(Error::new("duplicate_task"));
        }
        if tasks.len() >= self.max_tasks {
            return Err(Error::new("store_full"));
        }
        tasks.insert(task.id().to_owned(), (principal.to_owned(), task));
        Ok(())
    }

    fn get(&self, principal: &str, id: &TaskId, now_ms: u64) -> Result<TaskSnapshot> {
        let tasks = self.tasks.lock().map_err(|_| Error::new("storage"))?;
        tasks
            .get(id.as_str())
            .filter(|(owner, task)| owner == principal && task.is_live(now_ms))
            .map(|(_, task)| task.clone())
            .ok_or(Error::new("not_found"))
    }

    fn apply(
        &self,
        principal: &str,
        id: &TaskId,
        action: TaskAction,
        now_ms: u64,
    ) -> Result<TaskSnapshot> {
        let mut tasks = self.tasks.lock().map_err(|_| Error::new("storage"))?;
        let (_, task) = tasks
            .get_mut(id.as_str())
            .filter(|(owner, task)| owner == principal && task.is_live(now_ms))
            .ok_or(Error::new("not_found"))?;
        let mut next = task.clone();
        next.apply(action, now_ms)?;
        encode(&next)?;
        *task = next.clone();
        Ok(next)
    }
}

const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// SQLite-backed persistent task store. A transaction with an immediate
/// write lock serializes transitions even across independent connections.
/// The application owns database retention, filesystem permissions and
/// any encryption-at-rest requirements.
pub struct SqliteTaskStore {
    connection: Mutex<Connection>,
}

impl SqliteTaskStore {
    /// Open/create the task database. Call blocking SQLite methods outside
    /// async executor threads in latency-sensitive applications.
    ///
    /// # Errors
    /// Returns an error if the database cannot be initialized.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let connection = Connection::open(path).map_err(|_| Error::new("storage"))?;
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(|_| Error::new("storage"))?;
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS blitz_tasks_v2 (
                task_id TEXT PRIMARY KEY NOT NULL,
                owner TEXT NOT NULL,
                snapshot BLOB NOT NULL
            );",
            )
            .map_err(|_| Error::new("storage"))?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }
}

fn encode(task: &TaskSnapshot) -> Result<Vec<u8>> {
    let bytes = compact_json(&to_json(task)?)?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(Error::new("size_limit"));
    }
    Ok(bytes)
}

fn load(
    connection: &Connection,
    principal: &str,
    id: &TaskId,
    now_ms: u64,
) -> Result<TaskSnapshot> {
    let bytes: Option<Vec<u8>> = connection
        .query_row(
            "SELECT snapshot FROM blitz_tasks_v2 WHERE task_id = ?1 AND owner = ?2",
            params![id.as_str(), principal],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| Error::new("storage"))?;
    let bytes = bytes.ok_or(Error::new("not_found"))?;
    let task: TaskSnapshot = from_json(parse_json(&bytes, MAX_RECORD_BYTES)?)?;
    task.validate()?;
    if task.id() != id.as_str() {
        return Err(Error::new("storage"));
    }
    if !task.is_live(now_ms) {
        return Err(Error::new("not_found"));
    }
    Ok(task)
}

impl TaskStore for SqliteTaskStore {
    fn insert(&self, principal: &str, task: TaskSnapshot, now_ms: u64) -> Result<()> {
        check_seed(&task, principal, now_ms)?;
        let bytes = encode(&task)?;
        let connection = self.connection.lock().map_err(|_| Error::new("storage"))?;
        let inserted = connection
            .execute(
                "INSERT OR IGNORE INTO blitz_tasks_v2(task_id, owner, snapshot) VALUES(?1, ?2, ?3)",
                params![task.id(), principal, bytes],
            )
            .map_err(|_| Error::new("storage"))?;
        if inserted != 1 {
            return Err(Error::new("duplicate_task"));
        }
        Ok(())
    }

    fn get(&self, principal: &str, id: &TaskId, now_ms: u64) -> Result<TaskSnapshot> {
        let connection = self.connection.lock().map_err(|_| Error::new("storage"))?;
        load(&connection, principal, id, now_ms)
    }

    fn apply(
        &self,
        principal: &str,
        id: &TaskId,
        action: TaskAction,
        now_ms: u64,
    ) -> Result<TaskSnapshot> {
        let mut connection = self.connection.lock().map_err(|_| Error::new("storage"))?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Error::new("storage"))?;
        let mut task = load(&transaction, principal, id, now_ms)?;
        task.apply(action, now_ms)?;
        let bytes = encode(&task)?;
        let changed = transaction
            .execute(
                "UPDATE blitz_tasks_v2 SET snapshot=?1 WHERE task_id=?2 AND owner=?3",
                params![bytes, id.as_str(), principal],
            )
            .map_err(|_| Error::new("storage"))?;
        if changed != 1 {
            return Err(Error::new("storage"));
        }
        transaction.commit().map_err(|_| Error::new("storage"))?;
        Ok(task)
    }
}

/// Convenience RPC handler facade over a pluggable `TaskStore`.
#[derive(Clone)]
pub struct TaskRegistry {
    store: Arc<dyn TaskStore>,
}

impl TaskRegistry {
    /// Compose the task handlers with an application-chosen store.
    #[must_use]
    pub fn new(store: Arc<dyn TaskStore>) -> Self {
        Self { store }
    }

    /// Persist a new working task and only then return the task handle.
    ///
    /// # Errors
    /// Rejects missing capability or failed storage admission.
    pub fn create(
        &self,
        client: &ClientCapabilities,
        principal: &str,
        task: TaskSnapshot,
        now_ms: u64,
    ) -> Result<CreateTaskResult> {
        let result = create_task_result(client, &task.task().task, true)?;
        self.store.insert(principal, task, now_ms)?;
        Ok(result)
    }

    /// Handler for tasks/get.
    ///
    /// # Errors
    /// Returns `not_found` for expired, hidden or absent tasks.
    pub fn get(&self, principal: &str, id: &TaskId, now_ms: u64) -> Result<GetTaskResult> {
        Ok(self.store.get(principal, id, now_ms)?.poll())
    }

    /// Handler for tasks/update.
    ///
    /// # Errors
    /// Rejects invalid state or mismatched responses.
    pub fn update(
        &self,
        principal: &str,
        id: &TaskId,
        responses: InputResponses,
        now_ms: u64,
    ) -> Result<()> {
        self.store
            .apply(principal, id, TaskAction::Update(responses), now_ms)?;
        Ok(())
    }

    /// Handler for tasks/cancel: signal cancellation, not terminal state.
    ///
    /// # Errors
    /// Rejects missing, expired or terminal tasks.
    pub fn cancel(&self, principal: &str, id: &TaskId, now_ms: u64) -> Result<()> {
        self.store
            .apply(principal, id, TaskAction::Cancel, now_ms)?;
        Ok(())
    }

    /// Worker access to the stored private state, including cancellation.
    ///
    /// # Errors
    /// Returns `not_found` when the task is not visible or has expired.
    pub fn snapshot(&self, principal: &str, id: &TaskId, now_ms: u64) -> Result<TaskSnapshot> {
        self.store.get(principal, id, now_ms)
    }

    /// Worker mutation; cancellation acknowledgement and completion use the
    /// same atomic transition mechanism as client operations.
    ///
    /// # Errors
    /// Rejects invalid transitions and store failures.
    pub fn worker_action(
        &self,
        principal: &str,
        id: &TaskId,
        action: TaskAction,
        now_ms: u64,
    ) -> Result<TaskSnapshot> {
        self.store.apply(principal, id, action, now_ms)
    }
}

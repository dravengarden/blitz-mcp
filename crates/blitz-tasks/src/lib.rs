//! SEP-2663 task state machine and transactionally updated task stores.
//!
//! Tasks are server-directed and survive individual MCP requests. Cancellation
//! is cooperative: requesting it does not immediately make a task terminal.
//! Use SQLite for persistence across process restarts, or memory for local work.

mod lifecycle;
mod store;

pub use lifecycle::{Lifecycle, LifecycleEvent, TaskAction, TaskSnapshot, create_task_result};
pub use rmcp::model::{
    CreateTaskResult, DetailedTask, GetTaskResult, TASKS_EXTENSION_ID, Task, TaskPayload,
    TaskStatus,
};
pub use store::{MemoryTaskStore, SqliteTaskStore, TaskRegistry, TaskStore};

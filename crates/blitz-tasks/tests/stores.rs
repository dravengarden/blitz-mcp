//! Both adapters apply atomic, principal-scoped lifecycle transitions.

use blitz_protocol::{TaskId, to_json};
use blitz_tasks::{
    MemoryTaskStore, SqliteTaskStore, TaskAction, TaskSnapshot, TaskStatus, TaskStore,
};
use rmcp::model::{CallToolResult, ErrorData};
use serde_json::json;
use std::sync::{Arc, Barrier};

fn exercise(store: &dyn TaskStore) {
    let id = TaskId::new("sample-task").unwrap();
    store
        .insert(
            "tenant-a",
            TaskSnapshot::new(id.clone(), 1000, Some(1000), Some(20)).unwrap(),
            1000,
        )
        .unwrap();
    assert!(store.get("tenant-b", &id, 1000).is_err());
    assert!(
        store
            .apply("tenant-b", &id, TaskAction::Cancel, 1010)
            .is_err()
    );
    let cancelled = store
        .apply("tenant-a", &id, TaskAction::Cancel, 1010)
        .unwrap();
    assert!(cancelled.lifecycle().cancel_requested);
    assert_eq!(cancelled.lifecycle().status, TaskStatus::Working);
    let done = store
        .apply(
            "tenant-a",
            &id,
            TaskAction::Complete(CallToolResult::structured(json!({"count":1}))),
            1020,
        )
        .unwrap();
    assert_eq!(done.lifecycle().status, TaskStatus::Completed);
    assert!(
        store
            .apply("tenant-a", &id, TaskAction::CancelAck, 1030)
            .is_err()
    );
    assert!(
        store
            .apply(
                "tenant-a",
                &id,
                TaskAction::Fail(ErrorData::internal_error("synthetic", None)),
                1030
            )
            .is_err()
    );
    assert_eq!(
        to_json(&done.poll()).unwrap()["result"]["structuredContent"]["count"],
        1
    );
    assert!(store.get("tenant-a", &id, 2000).is_err());
}

#[test]
fn memory_lifecycle() {
    exercise(&MemoryTaskStore::new(16));
}

#[test]
fn sqlite_lifecycle_and_persistence() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("sample.sqlite");
    exercise(&SqliteTaskStore::open(&db).unwrap());
    let reopened = SqliteTaskStore::open(&db).unwrap();
    let task = reopened
        .get("tenant-a", &TaskId::new("sample-task").unwrap(), 1040)
        .unwrap();
    assert_eq!(task.lifecycle().status, TaskStatus::Completed);
}

#[test]
fn sqlite_concurrent_terminal_race_is_atomic() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("sample.sqlite");
    let first = SqliteTaskStore::open(&db).unwrap();
    let second = SqliteTaskStore::open(&db).unwrap();
    let id = TaskId::new("sample-race").unwrap();
    first
        .insert(
            "tenant-a",
            TaskSnapshot::new(id.clone(), 1000, Some(2000), None).unwrap(),
            1000,
        )
        .unwrap();
    first
        .apply("tenant-a", &id, TaskAction::Cancel, 1001)
        .unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let main_barrier = Arc::clone(&barrier);
    let other_id = id.clone();
    let worker = std::thread::spawn(move || {
        barrier.wait();
        second
            .apply("tenant-a", &other_id, TaskAction::CancelAck, 1002)
            .is_ok()
    });
    main_barrier.wait();
    let completed = first
        .apply(
            "tenant-a",
            &id,
            TaskAction::Complete(CallToolResult::success(Vec::new())),
            1002,
        )
        .is_ok();
    assert_ne!(completed, worker.join().unwrap());
    assert!(
        first
            .get("tenant-a", &id, 1003)
            .unwrap()
            .lifecycle()
            .status
            .is_terminal()
    );
}

//! Tests for task-to-tool-call links, the live task snapshot, and the
//! terminal-transition broadcast.
//!
//! They live in their own module because `tests.rs` is at its code-size
//! ratchet; being a child of the `tests` module keeps every helper and import
//! of the parent available unchanged.

use super::*;

pub(super) fn running_status_fixture(task_id: &str, session_id: &str) -> TaskStatusFile {
    TaskStatusFile {
        task_id: task_id.to_string(),
        tool_name: "swarm".to_string(),
        display_name: None,
        session_id: session_id.to_string(),
        status: BackgroundTaskStatus::Running,
        exit_code: None,
        error: None,
        started_at: Timestamp::now().to_rfc3339(),
        completed_at: None,
        duration_secs: None,
        pid: None,
        owner_pid: None,
        owner_instance: None,
        detached: false,
        notify: false,
        wake: false,
        progress: None,
        event_history: Vec::new(),
        stall_wake_seconds: None,
        tool_call_id: None,
        command: None,
        cwd: None,
    }
}

pub(super) async fn write_status_fixture(manager: &BackgroundTaskManager, status: &TaskStatusFile) {
    let path = manager.status_path_for(&status.task_id);
    let json = serde_json::to_string_pretty(status).expect("serialize status fixture");
    tokio::fs::write(&path, json).await.expect("write fixture");
}

/// A tool-call-linked task is discoverable by that link while it runs, and a
/// cancellation reports exactly one `FinalizedTask` marked cancelled.
#[tokio::test]
async fn tool_call_link_survives_cancel_and_reports_one_finalization() -> Result<()> {
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let mut finalized = manager.subscribe_finalized();

    let info = manager
        .spawn_with_notify_for_tool_call(
            "bash",
            Some("sleep".to_string()),
            "session-link",
            false,
            false,
            "call-1",
            Some("sleep 30"),
            Some(std::path::Path::new("/tmp")),
            |_output_path| async move {
                sleep(Duration::from_secs(60)).await;
                Ok(TaskResult::completed(Some(0)))
            },
        )
        .await?;

    let live = manager.live_tasks_for_session("session-link").await;
    assert_eq!(live.len(), 1, "the spawned task must be listed as live");
    assert_eq!(live[0].task_id, info.task_id);
    assert_eq!(live[0].tool_call_id.as_deref(), Some("call-1"));
    assert_eq!(live[0].command.as_deref(), Some("sleep 30"));
    assert_eq!(live[0].cwd.as_deref(), Some("/tmp"));

    let found = manager
        .task_for_tool_call("session-link", "call-1")
        .await
        .ok_or_else(|| anyhow!("tool call lookup should find the live task"))?;
    assert_eq!(found.task_id, info.task_id);
    assert!(
        manager
            .task_for_tool_call("session-link", "call-unknown")
            .await
            .is_none()
    );

    assert!(
        manager
            .cancel_with_grace(&info.task_id, Duration::from_millis(10))
            .await?
    );

    let event = tokio::time::timeout(Duration::from_secs(5), finalized.recv())
        .await
        .map_err(|_| anyhow!("no finalization broadcast within 5s"))?
        .map_err(|err| anyhow!("finalization broadcast closed: {err}"))?;
    assert_eq!(event.task_id, info.task_id);
    assert_eq!(event.session_id, "session-link");
    assert_eq!(event.tool_call_id.as_deref(), Some("call-1"));
    assert!(event.cancelled, "a user cancellation must say so");
    assert_eq!(event.status, BackgroundTaskStatus::Failed);
    assert_eq!(event.exit_code, None);
    assert_eq!(event.signal, None);

    // Exactly one event: a second observation must not produce another.
    assert!(matches!(
        finalized.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    let final_status = manager
        .status(&info.task_id)
        .await
        .ok_or_else(|| anyhow!("cancelled task status should exist"))?;
    assert_eq!(final_status.error.as_deref(), Some("Cancelled by user"));
    assert_eq!(final_status.tool_call_id.as_deref(), Some("call-1"));
    assert_eq!(final_status.command.as_deref(), Some("sleep 30"));
    assert!(manager.live_tasks_for_session("session-link").await.is_empty());
    Ok(())
}

/// A status file written before the link fields existed still reads, and a
/// session's live list never includes another session's tasks.
#[tokio::test]
async fn legacy_status_reads_without_links_and_sessions_stay_separate() -> Result<()> {
    let legacy = r#"{
        "task_id": "000001legacy",
        "tool_name": "bash",
        "session_id": "session-legacy",
        "status": "completed",
        "exit_code": 0,
        "error": null,
        "started_at": "2026-01-01T00:00:00+00:00",
        "completed_at": "2026-01-01T00:00:01+00:00",
        "duration_secs": 1.0
    }"#;
    let parsed: TaskStatusFile = serde_json::from_str(legacy).expect("legacy status must parse");
    assert_eq!(parsed.tool_call_id, None);
    assert_eq!(parsed.command, None);
    assert_eq!(parsed.cwd, None);

    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let info_a = manager
        .spawn_with_notify_for_tool_call(
            "bash",
            None,
            "session-a",
            false,
            false,
            "call-a",
            None,
            None,
            |_output_path| async move {
                sleep(Duration::from_secs(60)).await;
                Ok(TaskResult::completed(Some(0)))
            },
        )
        .await?;
    let info_b = manager
        .spawn_with_notify_for_tool_call(
            "bash",
            None,
            "session-b",
            false,
            false,
            "call-b",
            None,
            None,
            |_output_path| async move {
                sleep(Duration::from_secs(60)).await;
                Ok(TaskResult::completed(Some(0)))
            },
        )
        .await?;

    let live_a = manager.live_tasks_for_session("session-a").await;
    assert_eq!(live_a.len(), 1);
    assert_eq!(live_a[0].task_id, info_a.task_id);
    assert!(live_a.iter().all(|task| task.session_id == "session-a"));
    assert!(live_a.iter().all(|task| task.task_id != info_b.task_id));
    assert_eq!(manager.live_tasks_for_session("session-b").await.len(), 1);
    assert!(manager.live_tasks_for_session("session-none").await.is_empty());
    assert!(manager.task_for_tool_call("session-b", "call-a").await.is_none());

    manager.cancel(&info_a.task_id).await?;
    manager.cancel(&info_b.task_id).await?;
    Ok(())
}

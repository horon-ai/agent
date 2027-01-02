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

/// Cancelling a detached task must reap the terminated child so it never lingers
/// as a zombie (`STAT=Z`), and must not leave grandchildren running.
#[tokio::test]
async fn detached_cancel_reaps_child_without_zombie() -> Result<()> {
    if !horon_agent_platform::process::process_groups_supported() {
        return Ok(());
    }
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let info = manager.reserve_task_info()?;
    let gc_pid_file = tmp.path().join("gc.pid");
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", &format!("sleep 30 & echo $! > '{}'; wait", gc_pid_file.display())])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let child = horon_agent_platform::spawn_detached(&mut cmd)?;
    let pid = child.id();
    drop(child);

    let mut gc_pid = None;
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(&gc_pid_file)
            && let Ok(parsed) = text.trim().parse::<u32>()
        {
            gc_pid = Some(parsed);
            break;
        }
        sleep(Duration::from_millis(20)).await;
    }
    let gc_pid = gc_pid.ok_or_else(|| anyhow!("detached grandchild pid not recorded"))?;

    manager
        .register_detached_task(
            &info,
            "bash",
            None,
            "session-detached-cancel",
            pid,
            &Timestamp::now().to_rfc3339(),
            false,
            false,
        )
        .await;

    assert!(
        manager
            .cancel_with_grace(&info.task_id, Duration::from_millis(200))
            .await?
    );
    assert_eq!(
        horon_agent_platform::try_reap_child_process(pid)?,
        None,
        "detached child pid {pid} remained an unreaped zombie after cancel"
    );
    assert!(
        !horon_agent_platform::is_process_running(gc_pid),
        "detached grandchild pid {gc_pid} survived cancel"
    );
    let final_status = manager
        .status(&info.task_id)
        .await
        .ok_or_else(|| anyhow!("status should exist"))?;
    assert_eq!(final_status.status, BackgroundTaskStatus::Failed);
    assert_eq!(final_status.error.as_deref(), Some("Cancelled by user"));
    Ok(())
}

/// The `SIGCHLD` reaper promptly reaps naturally exiting detached children and
/// preserves their real exit code without waiting for a caller to poll `status`.
#[tokio::test]
async fn detached_natural_exit_reaps_and_preserves_exit_code() -> Result<()> {
    if !horon_agent_platform::process::process_groups_supported() {
        return Ok(());
    }
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let reaper_handle = manager.start_child_reaper();
    let mut finalized = manager.subscribe_finalized();

    let info = manager.reserve_task_info()?;
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "sleep 0.1; exit 9"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let child = horon_agent_platform::spawn_detached(&mut cmd)?;
    let pid = child.id();
    drop(child);

    manager
        .register_detached_task(
            &info,
            "bash",
            None,
            "session-detached-natural",
            pid,
            &Timestamp::now().to_rfc3339(),
            false,
            false,
        )
        .await;

    let event = tokio::time::timeout(Duration::from_secs(5), finalized.recv())
        .await
        .map_err(|_| anyhow!("detached child was not reaped and finalized promptly"))?
        .map_err(|err| anyhow!("finalized channel closed: {err}"))?;
    assert_eq!(event.task_id, info.task_id);
    assert_eq!(event.exit_code, Some(9));
    assert!(!event.cancelled);
    assert_eq!(
        horon_agent_platform::try_reap_child_process(pid)?,
        None,
        "naturally exited detached child {pid} must already be reaped"
    );
    if let Some(handle) = reaper_handle {
        handle.abort();
    }
    Ok(())
}

/// Stopping the server (`stop_detached_children`) terminates and reaps detached
/// tasks parented by this process without leaving orphans or zombies.
#[tokio::test]
async fn stop_detached_children_terminates_and_reaps_own_detached_task() -> Result<()> {
    if !horon_agent_platform::process::process_groups_supported() {
        return Ok(());
    }
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let info = manager.reserve_task_info()?;
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "sleep 30"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let child = horon_agent_platform::spawn_detached(&mut cmd)?;
    let pid = child.id();
    drop(child);

    manager
        .register_detached_task(
            &info,
            "bash",
            None,
            "session-detached-stop",
            pid,
            &Timestamp::now().to_rfc3339(),
            false,
            false,
        )
        .await;

    let stopped = manager.stop_detached_children("server stopped").await;
    assert_eq!(stopped, 1);
    assert!(!horon_agent_platform::is_process_running(pid));
    assert_eq!(horon_agent_platform::try_reap_child_process(pid)?, None);
    let status = manager
        .status(&info.task_id)
        .await
        .ok_or_else(|| anyhow!("status should exist"))?;
    assert_eq!(status.status, BackgroundTaskStatus::Failed);
    assert_eq!(status.error.as_deref(), Some("server stopped"));
    Ok(())
}

/// Holding `try_idle_guard()` (the read lock taken by idle-exit and idle-reload
/// admission) must not deadlock `stop_left_groups()` or `stop_detached_children()`.
#[tokio::test]
async fn idle_guard_does_not_deadlock_left_group_or_detached_shutdown() -> Result<()> {
    if !horon_agent_platform::process::process_groups_supported() {
        return Ok(());
    }
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let info = manager.reserve_task_info()?;
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "sleep 30"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let child = horon_agent_platform::spawn_detached(&mut cmd)?;
    let pid = child.id();
    drop(child);

    manager
        .register_detached_task(
            &info,
            "bash",
            None,
            "session-idle-guard",
            pid,
            &Timestamp::now().to_rfc3339(),
            false,
            false,
        )
        .await;

    let idle_guard = manager
        .try_idle_guard()
        .ok_or_else(|| anyhow!("idle guard must succeed when no in-process tasks exist"))?;
    let (left_count, detached_count) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(
            manager.stop_left_groups(),
            manager.stop_detached_children("idle shutdown")
        )
    })
    .await
    .map_err(|_| anyhow!("idle shutdown deadlocked while holding try_idle_guard"))?;
    drop(idle_guard);

    assert_eq!(left_count, 0);
    assert_eq!(detached_count, 1);
    assert!(!horon_agent_platform::is_process_running(pid));
    assert_eq!(horon_agent_platform::try_reap_child_process(pid)?, None);
    Ok(())
}

/// A detached task already running before `start_child_reaper()` (reload-inherited
/// child) must be promoted to `detached_pids` without losing its real exit code
/// to the inherited-PID sweep.
#[tokio::test]
async fn reload_inherited_detached_task_preserves_exit_code() -> Result<()> {
    if !horon_agent_platform::process::process_groups_supported() {
        return Ok(());
    }
    let tmp = tempdir()?;
    // Simulate the pre-reload daemon writing the detached status file on disk,
    // then starting a fresh manager whose `start_child_reaper()` snapshots
    // `direct_child_pids()` into `inherited_pids` before `seed_running_detached_tasks`
    // promotes the PID to `detached_pids`.
    let old_manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let info = old_manager.reserve_task_info()?;
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "sleep 0.25; exit 17"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let child = horon_agent_platform::spawn_detached(&mut cmd)?;
    let pid = child.id();
    drop(child);

    old_manager
        .register_detached_task(
            &info,
            "bash",
            None,
            "session-reload-inherited",
            pid,
            &Timestamp::now().to_rfc3339(),
            false,
            false,
        )
        .await;
    drop(old_manager);

    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let mut finalized = manager.subscribe_finalized();
    let reaper_handle = manager.start_child_reaper();
    let event = tokio::time::timeout(Duration::from_secs(5), finalized.recv())
        .await
        .map_err(|_| anyhow!("reload-inherited detached child was not finalized"))?
        .map_err(|err| anyhow!("finalized channel closed: {err}"))?;
    if let Some(handle) = reaper_handle {
        handle.abort();
    }

    assert_eq!(event.task_id, info.task_id);
    assert_eq!(event.exit_code, Some(17));
    assert_eq!(horon_agent_platform::try_reap_child_process(pid)?, None);
    Ok(())
}

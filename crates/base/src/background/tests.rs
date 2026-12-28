use super::*;
use anyhow::anyhow;
use tempfile::tempdir;
use tokio::time::{Duration, sleep};

mod finalize;

use finalize::{running_status_fixture, write_status_fixture};

#[tokio::test]
async fn wait_returns_when_task_finishes() -> Result<()> {
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());

    let info = manager
        .spawn_with_notify(
            "bash",
            None,
            "session-wait-finish",
            false,
            false,
            |output_path| async move {
                sleep(Duration::from_millis(25)).await;
                tokio::fs::write(&output_path, "done").await?;
                Ok(TaskResult::completed(Some(0)))
            },
        )
        .await?;

    let wait_result = manager
        .wait(&info.task_id, Duration::from_secs(2), true)
        .await
        .ok_or_else(|| anyhow!("task should exist"))?;

    assert_eq!(wait_result.reason, BackgroundTaskWaitReason::Finished);
    assert_eq!(wait_result.task.status, BackgroundTaskStatus::Completed);
    assert_eq!(wait_result.task.exit_code, Some(0));
    Ok(())
}

/// A process that ends would otherwise leave the children of its shells behind.
#[tokio::test]
async fn ending_the_process_ends_a_task_with_its_children_and_records_why() -> Result<()> {
    if !horon_agent_platform::process::process_groups_supported() {
        return Ok(());
    }
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let mut command = std::process::Command::new("sh");
    command.args(["-c", "sleep 60 & wait"]);
    horon_agent_platform::process::isolate_process_group(&mut command);
    let started = std::time::Instant::now();
    let child = command.stdout(std::process::Stdio::piped()).spawn()?;
    let pid = child.id();
    let info = manager
        .spawn("bash", "session-ends", |_| std::future::pending())
        .await?;
    manager.record_task_pid(&info.task_id, pid).await?;
    // The pipe ends only once the shell and its `sleep` are both gone.
    let ended = std::thread::spawn(move || child.wait_with_output());

    assert_eq!(manager.stop_live_tasks("the run ended").await, 1);

    assert!(ended.join().is_ok_and(|output| output.is_ok()));
    assert!(started.elapsed() < Duration::from_secs(30));
    let status = manager
        .status(&info.task_id)
        .await
        .ok_or_else(|| anyhow!("no record"))?;
    assert_eq!(status.status, BackgroundTaskStatus::Failed);
    assert_eq!(status.error.as_deref(), Some("the run ended"));
    assert_eq!(manager.stop_live_tasks("again").await, 0);
    Ok(())
}

#[tokio::test]
async fn ending_the_process_ends_what_a_finished_command_left_running() -> Result<()> {
    if !horon_agent_platform::process::process_groups_supported() {
        return Ok(());
    }
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let mut command = std::process::Command::new("sh");
    command.args(["-c", "sleep 60 &"]);
    horon_agent_platform::process::isolate_process_group(&mut command);
    let started = std::time::Instant::now();
    let mut child = command.stdout(std::process::Stdio::piped()).spawn()?;
    let output = child.stdout.take().ok_or_else(|| anyhow!("no output"))?;
    assert!(child.wait()?.success());
    manager.leave_group(child.id());

    manager.stop_live_tasks("the run ended").await;

    // The pipe ends only once `sleep` is gone.
    assert_eq!(std::io::read_to_string(output)?, "");
    assert!(started.elapsed() < Duration::from_secs(30));

    // Invalid PGIDs (0, 1, overflow) must be refused at the platform boundary
    // and never signalled on shutdown.
    for invalid in [0, 1, u32::MAX] {
        let err =
            horon_agent_platform::signal_detached_process_group(invalid, 0).expect_err("invalid PGID must be refused");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        manager.leave_group(invalid);
    }
    assert_eq!(manager.stop_live_tasks("noop").await, 0);

    // Once a left group is transferred via `unleave_group`, `stop_live_tasks`
    // must no longer terminate it as an untracked left group.
    let mut handed = std::process::Command::new("sh");
    handed.args(["-c", "sleep 60 >/dev/null 2>&1 &"]);
    horon_agent_platform::process::isolate_process_group(&mut handed);
    let mut child = handed.spawn()?;
    let pid = child.id();
    assert!(child.wait()?.success());
    manager.leave_group(pid);
    manager.unleave_group(pid);
    assert_eq!(manager.stop_live_tasks("run ended").await, 0);
    assert!(
        horon_agent_platform::signal_detached_process_group(pid, 0).is_ok(),
        "unleft group must survive stop_live_tasks until its new owner stops it"
    );
    horon_agent_platform::terminate_process_group(pid, Duration::from_secs(1));
    Ok(())
}

/// A task that could not write its files would run unseen, so it is refused.
#[tokio::test]
async fn a_task_is_refused_when_its_directory_is_not_usable() -> Result<()> {
    let tmp = tempdir()?;
    let taken = tmp.path().join("taken");
    std::fs::write(&taken, "not a directory")?;
    let manager = BackgroundTaskManager::with_output_dir(taken.clone());

    let refused = manager
        .spawn("bash", "session-no-dir", |_| async {
            Ok(TaskResult::completed(Some(0)))
        })
        .await;
    let error = refused.err().ok_or_else(|| anyhow!("the task must not start"))?;
    assert!(error.to_string().contains("taken"), "{error}");
    Ok(())
}

#[tokio::test]
async fn reconcile_marks_orphan_from_reloaded_process_failed() -> Result<()> {
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());

    // Same PID, different instance token: exactly what an exec-based server
    // reload leaves behind.
    let mut orphan = running_status_fixture("orphan1aaaa", "session-orphan");
    orphan.owner_pid = Some(std::process::id());
    orphan.owner_instance = Some("previous-process-image".to_string());
    write_status_fixture(&manager, &orphan).await;

    manager.end_orphaned_tasks().await;

    let status = manager
        .status("orphan1aaaa")
        .await
        .ok_or_else(|| anyhow!("status should exist"))?;
    assert_eq!(status.status, BackgroundTaskStatus::Failed);
    let error = status.error.unwrap_or_default();
    assert!(
        error.contains("orphaned") && error.contains("reloaded"),
        "error should explain the reload orphaning, got: {error}"
    );
    assert!(status.completed_at.is_some());
    Ok(())
}

/// A command whose server died with it is over, whatever its record says. One
/// that outlived its server is still running.
#[tokio::test]
async fn a_command_that_died_with_its_server_is_not_listed_as_running() -> Result<()> {
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    for (id, child) in [
        ("dead1aaaaaa", i32::MAX.unsigned_abs() - 1),
        ("alive1aaaaa", std::process::id()),
    ] {
        let mut task = running_status_fixture(id, "session-orphan");
        task.owner_pid = Some(std::process::id());
        task.owner_instance = Some("previous-process-image".to_string());
        task.pid = Some(child);
        write_status_fixture(&manager, &task).await;
    }

    let states: Vec<_> = manager
        .list()
        .await
        .into_iter()
        .map(|task| (task.task_id, task.status))
        .collect();
    assert_eq!(
        states,
        [
            ("dead1aaaaaa".to_string(), BackgroundTaskStatus::Failed),
            ("alive1aaaaa".to_string(), BackgroundTaskStatus::Running),
        ]
    );
    Ok(())
}

fn retention_manager(
    tmp: &std::path::Path,
    retention: ArtifactRetention,
    policy: ArtifactRetentionPolicy,
) -> BackgroundTaskManager {
    BackgroundTaskManager::with_retention(tmp.to_path_buf(), retention, policy)
}

#[tokio::test]
async fn retention_never_removes_a_running_task() -> Result<()> {
    let tmp = tempdir()?;
    let manager = retention_manager(
        tmp.path(),
        ArtifactRetention {
            byte_budget: 1,
            file_budget: 10_000,
            retain_recent_terminal: RETAIN_RECENT_TERMINAL,
        },
        ArtifactRetentionPolicy::Rotate,
    );

    let running = running_status_fixture("running-1", "session-retention");
    write_status_fixture(&manager, &running).await;
    tokio::fs::write(manager.output_path_for("running-1"), "z".repeat(4_000)).await?;

    let report = manager.enforce_artifact_budget().await;

    assert_eq!(report.removed_files, 0);
    assert!(tmp.path().join("running-1.output").exists());
    assert!(tmp.path().join("running-1.status.json").exists());
    assert!(report.over_budget);
    Ok(())
}

/// An existing task must never read as missing while its status file is being
/// rewritten. Before status writes went through `write_status_json`, the file
/// was truncated in place and a concurrent `status()` could parse an empty or
/// half-written document and return `None` (the app-core
/// `test_background_command_*` "status should exist" failures).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn status_reads_never_observe_a_torn_write() -> Result<()> {
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let mut status = running_status_fixture("atomic1aaaa", "session-atomic");
    // A full event history makes the document as large as a busy real task's,
    // so a truncate-then-write window is wide enough to be observed.
    status.event_history = (0..50)
        .map(|step| BackgroundTaskEventRecord {
            kind: BackgroundTaskEventKind::Progress,
            timestamp: Timestamp::now().to_rfc3339(),
            message: Some(format!("step {step} of a long running build")),
            status: None,
            exit_code: None,
            progress: None,
        })
        .collect();
    let path = manager.status_path_for(&status.task_id);
    write_status_json(&path, &serde_json::to_string_pretty(&status)?).await;
    assert!(
        manager.status(&status.task_id).await.is_some(),
        "fixture must be readable before the race starts"
    );

    let writer = {
        let path = path.clone();
        let status = status.clone();
        tokio::spawn(async move {
            for step in 0..400u32 {
                let mut snapshot = status.clone();
                snapshot.exit_code = Some(i32::try_from(step).unwrap_or(i32::MAX));
                let json = serde_json::to_string_pretty(&snapshot).expect("serialize status");
                write_status_json(&path, &json).await;
            }
        })
    };

    let mut reads = 0usize;
    while !writer.is_finished() {
        let read = manager
            .status(&status.task_id)
            .await
            .ok_or_else(|| anyhow!("existing task read as missing after {reads} clean reads"))?;
        assert_eq!(read.task_id, status.task_id);
        assert_eq!(read.event_history.len(), 50, "a partial document must never parse");
        reads += 1;
    }
    writer.await?;
    assert!(reads > 0, "the reader must overlap the writer");
    let final_read = manager
        .status(&status.task_id)
        .await
        .ok_or_else(|| anyhow!("status should exist after the last write"))?;
    assert_eq!(final_read.exit_code, Some(399));

    let leftovers: Vec<_> = std::fs::read_dir(tmp.path())?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "temporary files left behind: {leftovers:?}");
    Ok(())
}

#[tokio::test]
async fn cleanup_filtered_handles_extreme_max_age_hours_without_panic_or_deleting_fresh_files() -> Result<()> {
    let tmp = tempdir()?;
    let manager = BackgroundTaskManager::with_output_dir(tmp.path().to_path_buf());
    let fresh = tmp.path().join("fresh.output");
    std::fs::write(&fresh, b"keep me")?;

    let filter = std::collections::HashSet::new();
    for extreme in [u64::MAX, 1_000_000_000_000] {
        let report = manager.cleanup_filtered(extreme, &filter, false).await?;
        assert_eq!(
            report.removed_files, 0,
            "extreme max_age_hours={extreme} deleted fresh file"
        );
        assert!(fresh.exists(), "fresh file must survive max_age_hours={extreme}");
    }
    Ok(())
}

//! A bash command counts toward its session's resources for exactly as long as
//! it runs: in the foreground, in the background, and after a timeout hands a
//! foreground command to the background manager.
//!
//! Each test drives the tool the model calls and reads the registry the
//! `resources` runtime command reports from.

use super::*;
use crate::session_processes::{self, ToolProcessKind};
use std::time::{Duration, Instant};

fn ctx(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "resource-msg".to_string(),
        tool_call_id: format!("resource-call-{session}"),
        working_dir: Some(std::path::PathBuf::from("/tmp")),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::Direct,
    }
}

fn session(name: &str) -> String {
    format!("bash-resource-{name}-{}", std::process::id())
}

/// The registered rows of `session`, waiting up to `wait` for `wanted` to hold.
async fn rows_until(
    session: &str,
    wait: Duration,
    wanted: impl Fn(&[session_processes::ProcessUsage]) -> bool,
) -> Vec<session_processes::ProcessUsage> {
    let deadline = Instant::now() + wait;
    loop {
        let rows = session_processes::snapshot(session).processes;
        if wanted(&rows) || Instant::now() >= deadline {
            return rows;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_foreground_command_is_counted_while_it_runs() {
    let id = session("foreground");
    let run = tokio::spawn({
        let id = id.clone();
        async move { BashTool::new().execute(json!({"command": "sleep 1"}), ctx(&id)).await }
    });
    let rows = rows_until(&id, Duration::from_secs(3), |rows| !rows.is_empty()).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].kind, ToolProcessKind::Bash);
    assert_eq!(rows[0].label, "sleep 1");
    assert!(rows[0].memory_bytes > 0);

    run.await.unwrap().expect("the command finishes");
    assert!(session_processes::snapshot(&id).processes.is_empty());
}

#[tokio::test]
async fn a_background_command_is_counted_until_it_exits() {
    let id = session("background");
    let output = BashTool::new()
        .execute(json!({"command": "sleep 1", "run_in_background": true}), ctx(&id))
        .await
        .expect("the background job starts");
    assert_eq!(output.metadata.as_ref().unwrap()["background"], true);
    let rows = rows_until(&id, Duration::from_secs(3), |rows| !rows.is_empty()).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].kind, ToolProcessKind::Background);
    assert_eq!(rows[0].label, "sleep 1");

    let rows = rows_until(&id, Duration::from_secs(10), <[_]>::is_empty).await;
    assert!(rows.is_empty(), "the finished job is still counted: {rows:?}");
}

#[tokio::test]
async fn a_promoted_foreground_command_stays_counted_after_the_tool_returns() {
    let id = session("promoted");
    let output = BashTool::new()
        .execute(json!({"command": "sleep 1; echo done", "timeout": 100}), ctx(&id))
        .await
        .expect("the timeout promotes the command");
    assert_eq!(output.metadata.as_ref().unwrap()["timeout_promoted"], true);
    let rows = session_processes::snapshot(&id).processes;
    assert_eq!(rows.len(), 1, "the promoted command is still running: {rows:?}");
    assert_eq!(rows[0].kind, ToolProcessKind::Bash);

    let rows = rows_until(&id, Duration::from_secs(10), <[_]>::is_empty).await;
    assert!(rows.is_empty(), "the finished command is still counted: {rows:?}");
}

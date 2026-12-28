//! Live output notices for a finite background job (#466).
//!
//! Every test drives the tool the model calls and reads what the owner receives,
//! so nothing here pins the matcher's internals: the pattern is compiled, the
//! notice is published, and the job either runs or does not.

use super::*;
use crate::bus::{BackgroundTaskStatus, Bus, BusEvent};
use serde_json::json;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

fn notify_ctx(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "notify-msg".to_string(),
        tool_call_id: "notify-call".to_string(),
        working_dir: Some(std::path::PathBuf::from("/tmp")),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::Direct,
    }
}

/// Start a finite background job and return its task id.
async fn start_job(session: &str, input: serde_json::Value) -> String {
    let output = BashTool::new()
        .execute(input, notify_ctx(session))
        .await
        .expect("the background job should start");
    output.metadata.expect("background metadata")["task_id"]
        .as_str()
        .expect("task id")
        .to_string()
}

/// The next live notice published for `session`, or `None` when the job's
/// notices have been drained.
///
/// The bus is process-wide, so every other event — and every other session's
/// notices — is skipped rather than treated as a failure, and a lagged receiver
/// keeps reading instead of losing the rest of the stream.
async fn next_notice(bus: &mut broadcast::Receiver<BusEvent>, session: &str, wait: Duration) -> Option<String> {
    let deadline = Instant::now() + wait;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match tokio::time::timeout(remaining, bus.recv()).await {
            Ok(Ok(BusEvent::BackgroundOutput { session_id, text })) => {
                if session_id == session {
                    return Some(text);
                }
            }
            Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => {}
            Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => return None,
        }
    }
}

/// Stop a job through the tool an agent uses, so a test cannot leak a child.
async fn cancel_job(session: &str, task_id: &str) {
    let _ = super::super::bg::BgTool::new()
        .execute(json!({"action": "cancel", "task_id": task_id}), notify_ctx(session))
        .await;
}

/// A match on a running job reaches its owner before the process exits, names
/// the job and the stream, and wakes nothing on its own.
#[tokio::test]
async fn a_match_reaches_the_owner_while_the_job_runs() {
    let session = "notify-live";
    let mut bus = Bus::global().subscribe();

    let task_id = start_job(
        session,
        json!({
            "command": "printf 'READY 42\\n'; sleep 30",
            "run_in_background": true,
            "notify": false,
            "wake": false,
            "notify_pattern": "READY \\d+",
        }),
    )
    .await;

    let notice = next_notice(&mut bus, session, Duration::from_secs(30))
        .await
        .expect("a live notice before the job exits");
    assert!(notice.contains("READY 42"), "notice: {notice}");
    assert!(notice.contains(&task_id), "the notice names its job: {notice}");
    assert!(notice.contains("stdout"), "the notice names its stream: {notice}");

    // Still running, so this was a live notice rather than a completion report.
    let status = crate::background::global()
        .status(&task_id)
        .await
        .expect("the task status file");
    assert_eq!(status.status, BackgroundTaskStatus::Running);

    cancel_job(session, &task_id).await;
}

#[tokio::test]
async fn a_command_that_goes_on_shows_what_it_printed_and_keeps_adding_to_it() {
    let input = json!({
        "command": "echo first; printf 'Name? '; sleep 2; echo; echo second; exec sleep 60",
        "timeout": 1200,
    });
    let result = BashTool::new()
        .execute(input, notify_ctx("live-output"))
        .await
        .expect("promoted");
    assert!(
        result.output.ends_with("Last output so far:\nfirst\nName?"),
        "{}",
        result.output
    );

    let manager = crate::background::global();
    let task_id = result.metadata.expect("metadata")["task_id"]
        .as_str()
        .expect("id")
        .to_string();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let output = manager.output(&task_id).await.expect("output file");
        if output == "first\nName? \nsecond\n" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the running task shows {output:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let status = manager.status(&task_id).await.expect("status");
    assert_eq!(status.status, BackgroundTaskStatus::Running);
    manager.cancel(&task_id).await.expect("cancel");
}

/// A terminal nobody can type into makes `sudo` and editors wait for keys
/// until the timeout, so only a call that asks for one gets it.
#[tokio::test]
async fn a_terminal_is_given_only_where_someone_can_type_or_it_was_asked_for() {
    let command = "top() { if [ -t 0 ]; then echo terminal; else echo pipe; fi; }; top";
    for (input, expected) in [
        (json!({"command": command, "pty": "auto"}), "pipe"),
        (json!({"command": command, "pty": "always"}), "terminal"),
    ] {
        let result = BashTool::new()
            .execute(input, notify_ctx("no-keys"))
            .await
            .expect("the command runs");
        assert_eq!(result.output.trim(), expected);
    }
}

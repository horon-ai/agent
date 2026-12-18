#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::monitor::{self, MonitorTool};
use super::{Tool, ToolContext, ToolExecutionMode};
use serde_json::{Value, json};
use std::path::PathBuf;
struct HomeGuard {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl HomeGuard {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::Config::invalidate_cache();
        Self { _home: home, previous }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            crate::env::set_var("HORON_HOME", previous);
        } else {
            crate::env::remove_var("HORON_HOME");
        }
        crate::config::Config::invalidate_cache();
    }
}

fn context(session: &str, working_dir: Option<PathBuf>) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "message".to_string(),
        tool_call_id: "monitor-call".to_string(),
        working_dir,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

async fn call(tool: &MonitorTool, ctx: &ToolContext, input: Value) -> (String, Value, bool) {
    let output = tool.execute(input, ctx.clone()).await.expect("tool call");
    let metadata = output.metadata.unwrap_or(Value::Null);
    let is_error = metadata.get("error").is_some();
    (output.output, metadata, is_error)
}

#[test]
fn monitor_tool_denies_a_command_the_bash_gate_refuses() {
    let _env = crate::storage::lock_test_env();
    let _guard = HomeGuard::new();

    runtime().block_on(async {
        let tool = MonitorTool::new();
        let ctx = context("monitor-denied", None);
        let (output, metadata, is_error) = call(
            &tool,
            &ctx,
            json!({
                "intent": "try to wipe the root",
                "action": "create",
                "kind": "command",
                "command": "rm -rf /",
            }),
        )
        .await;
        assert!(is_error, "the bash gate must refuse this: {output}");
        assert_eq!(metadata["error"], "invalid");
        assert!(
            metadata["message"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase()
                .contains("blocked")
                || output.to_lowercase().contains("blocked"),
            "got {output}"
        );

        let (output, metadata, is_error) =
            call(&tool, &ctx, json!({"intent": "list after a refusal", "action": "list"})).await;
        assert!(!is_error, "{output}");
        let monitors = metadata["monitors"].as_array().expect("monitors");
        assert!(
            monitors.iter().all(|monitor| monitor["status"] != "running"),
            "a refused command leaves nothing running: {monitors:?}"
        );
    });
}

#[test]
fn monitor_tool_restores_a_file_monitor_from_the_journal() {
    let _env = crate::storage::lock_test_env();
    let _guard = HomeGuard::new();
    let workdir = tempfile::tempdir().expect("workdir");
    let watched = workdir.path().join("restored.log");
    std::fs::write(&watched, "before\n").expect("write");

    runtime().block_on(async {
        let tool = MonitorTool::new();
        let ctx = context("monitor-restore", Some(workdir.path().to_path_buf()));
        let (output, _, is_error) = call(
            &tool,
            &ctx,
            json!({"intent": "survive a restart", "action": "create", "kind": "file", "path": watched.to_string_lossy()}),
        )
        .await;
        assert!(!is_error, "{output}");
    });

    monitor::forget_session("monitor-restore");
    std::fs::write(&watched, "before\nafter the restart\n").expect("offline change");

    runtime().block_on(async {
        let tool = MonitorTool::new();
        let ctx = context("monitor-restore", Some(workdir.path().to_path_buf()));
        let (output, metadata, is_error) = call(&tool, &ctx, json!({"intent": "list", "action": "list"})).await;
        assert!(!is_error, "{output}");
        let monitors = metadata["monitors"].as_array().expect("monitors");
        assert_eq!(monitors.len(), 1, "the monitor came back: {monitors:?}");
        assert_eq!(monitors[0]["status"], "running");

        monitor::tick_for_test("monitor-restore").expect("tick after the restore");
        let queued = horon_agent_base::soft_interrupt_store::load("monitor-restore").expect("load");
        assert_eq!(queued.len(), 1, "one coalesced wake: {queued:?}");
        assert!(queued[0].content.contains("restored.log"), "got {}", queued[0].content);
        assert!(queued[0].content.contains("changed"), "got {}", queued[0].content);
    });
}

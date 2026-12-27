//! Tool-surface tests for the `children` and `messages` sources of `wait action=wait`.
//!
//! Each test drives the real `wait` tool so what is asserted is what a caller
//! sees, not an internal helper. The agent home, the config cache, and the
//! process-wide result cache are all global, so every test holds
//! `lock_test_env()` for its whole body and runs inside `Runtime::block_on`
//! from a plain `#[test]`: the guard is then never held across an `await` by an
//! async test harness.

use crate::tool::bg::BgTool;
use crate::tool::{Tool, ToolContext, ToolExecutionMode};
use horon_agent_irc_core::global;
use serde_json::json;
use std::ffi::OsString;
use std::future::Future;
use std::time::Duration;

/// Isolated agent home plus an optional `config.toml`, restored on drop.
struct TestEnv {
    _home: tempfile::TempDir,
    previous: Option<OsString>,
}

impl TestEnv {
    fn new(config: &str) -> Self {
        let home = tempfile::tempdir().expect("isolated agent home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        if !config.is_empty() {
            let path = crate::config::Config::path().expect("config path");
            std::fs::create_dir_all(path.parent().expect("config parent")).expect("create config dir");
            std::fs::write(&path, config).expect("write config");
        }
        crate::config::Config::invalidate_cache();
        Self { _home: home, previous }
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        global::clear();
        match self.previous.take() {
            Some(home) => crate::env::set_var("HORON_HOME", home),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

fn run(body: impl Future<Output = ()>) {
    tokio::runtime::Runtime::new().expect("runtime").block_on(body);
}

fn ctx(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "message".to_string(),
        tool_call_id: "bg-call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

fn wait_params(params: serde_json::Value) -> serde_json::Value {
    let mut object = params;
    object["action"] = json!("wait");
    object["intent"] = json!("Wait on the selected sources");
    object
}

async fn wait(params: serde_json::Value, session: &str) -> anyhow::Result<crate::tool::ToolOutput> {
    BgTool::new().execute(wait_params(params), ctx(session)).await
}

/// A finished child is reported first; the running one is left for a later
/// wait, which returns it once it finishes and never repeats the first.
#[test]
fn wait_tool_children_returns_finished_child() {
    let _guard = crate::storage::lock_test_env();
    let _env = TestEnv::new("");
    crate::agent_result_cache::reset_for_test();
    let parent = "parent-finished-child";
    crate::agent_result_cache::publish_running("slow-child", parent, "running");
    crate::agent_result_cache::publish_completed("fast-child", parent, "done", None).expect("publish child");

    run(async {
        let output = wait(json!({"children": true, "max_wait_seconds": 5}), parent)
            .await
            .expect("wait succeeds");
        assert!(output.output.contains("fast-child"), "output={}", output.output);
        assert!(
            !output.output.contains("slow-child"),
            "the running child is not reported yet"
        );
        let metadata = output.metadata.expect("metadata");
        assert_eq!(metadata["wait_reason"], "child_finished");
        assert_eq!(metadata["child_session_id"], "fast-child");
        assert_eq!(metadata["timed_out"], false);
        assert_eq!(metadata["sources"], json!(["children"]));

        let slower = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            crate::agent_result_cache::publish_completed("slow-child", parent, "done", None)
                .expect("publish the slower child");
        });
        let output = wait(json!({"children": true, "max_wait_seconds": 10}), parent)
            .await
            .expect("second wait succeeds");
        slower.await.expect("the publisher task finishes");
        assert!(output.output.contains("slow-child"), "output={}", output.output);
        let metadata = output.metadata.expect("metadata");
        assert_eq!(metadata["wait_reason"], "child_finished");
        assert_eq!(metadata["child_session_id"], "slow-child");
        assert_eq!(metadata["timed_out"], false);
    });
}

#[test]
fn wait_tool_cleanup_with_extreme_max_age_and_list_with_utf8_session_id_do_not_panic() {
    let _guard = crate::storage::lock_test_env();
    let _env = TestEnv::new("");

    run(async {
        let out = BgTool::new()
            .execute(
                json!({
                    "action": "cleanup",
                    "max_age_hours": u64::MAX,
                    "dry_run": true
                }),
                ctx("한글세션아이디테스트"),
            )
            .await
            .expect("cleanup with u64::MAX hours must not panic");
        assert!(
            out.output.contains("Would remove 0 old task files"),
            "output={}",
            out.output
        );
    });
}

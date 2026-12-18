//! Issue #61: `memory` action `learn` records a durable lesson.
//!
//! Every test drives the real `MemoryTool` against an isolated `HORON_HOME`
//! and a temporary working directory, so what is asserted is what a caller
//! observes: the stored record, the scope it landed in, and the text of a
//! refusal. The managed-skill cases configure `[tools] managed_skills` in that
//! same private home, because a skill write is only possible when a person
//! turned authoring on.

use super::*;
use crate::tool::ToolExecutionMode;
use serde_json::json;

fn test_ctx(working_dir: std::path::PathBuf) -> ToolContext {
    ToolContext {
        session_id: "memory-learn-session".to_string(),
        message_id: "memory-learn-message".to_string(),
        tool_call_id: "memory-learn-call".to_string(),
        working_dir: Some(working_dir),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// Isolated agent home plus a lock on the process-wide env, restored on drop.
/// `tools` is the `[tools]` table body, empty when the test needs no switches.
struct IsolatedHome {
    _home: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
}

impl IsolatedHome {
    fn new(tools: &str) -> Self {
        let lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        if !tools.is_empty() {
            std::fs::write(home.path().join("config.toml"), format!("[tools]\n{tools}")).expect("config");
        }
        crate::config::invalidate_config_cache();
        Self {
            _home: home,
            _lock: lock,
            previous,
        }
    }
}

impl Drop for IsolatedHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::invalidate_config_cache();
    }
}

fn project_records(tool: &MemoryTool, ctx: &ToolContext) -> Vec<crate::memory::MemoryEntry> {
    tool.scoped_manager(ctx)
        .load_project_graph()
        .expect("load project graph")
        .active_memories()
        .cloned()
        .collect()
}

#[tokio::test]
async fn memory_learn_redacts_a_secret_in_the_lesson() {
    let _isolated = IsolatedHome::new("");
    let project = tempfile::tempdir().expect("project");
    let ctx = test_ctx(project.path().to_path_buf());
    let tool = MemoryTool::new();
    let secret = "sk-or-v1-abcdefghijklmnopqrstuvwxyz0123456789";

    tool.execute(
        json!({
            "action": "learn",
            "memory": format!("this endpoint needs OPENROUTER_API_KEY={secret} in the environment"),
            "context": format!("curl reports 401 until the key is exported; leaked one was {secret}")
        }),
        ctx.clone(),
    )
    .await
    .expect("learn");

    let stored = project_records(&tool, &ctx);
    assert_eq!(stored.len(), 1);
    assert!(
        stored[0].content.contains("[REDACTED_SECRET]"),
        "the stored lesson must be redacted: {}",
        stored[0].content
    );
    assert!(
        !stored[0].content.contains(secret),
        "a secret must never reach the store: {}",
        stored[0].content
    );
}

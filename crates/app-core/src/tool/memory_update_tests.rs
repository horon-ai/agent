//! Issue #63: `memory` action `update` rewrites one record in place.
//!
//! Each test drives the real `MemoryTool` against an isolated
//! `HORON_HOME` and a temporary working directory, so the assertions are
//! about what a caller observes, not about a helper's internals.

use super::*;
use crate::tool::ToolExecutionMode;
use serde_json::json;

fn test_ctx(working_dir: std::path::PathBuf) -> ToolContext {
    ToolContext {
        session_id: "memory-update-session".to_string(),
        message_id: "memory-update-message".to_string(),
        tool_call_id: "memory-update-call".to_string(),
        working_dir: Some(working_dir),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// Isolated agent home plus a lock on the process-wide env, restored on drop.
struct IsolatedHome {
    _home: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
}

impl IsolatedHome {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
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

/// The `[id: ...]` tail `remember` prints, so a test can name the record.
fn remembered_id(output: &str) -> String {
    output
        .rsplit_once("[id: ")
        .map(|(_, tail)| tail.trim_end_matches(']').to_string())
        .expect("remember prints the id")
}

async fn remember(tool: &MemoryTool, ctx: &ToolContext, content: &str, tags: serde_json::Value) -> String {
    let mut input = json!({"action": "remember", "content": content, "scope": "project"});
    if !tags.is_null() {
        input["tags"] = tags;
    }
    remembered_id(&tool.execute(input, ctx.clone()).await.expect("remember").output)
}

fn store_entry(tool: &MemoryTool, ctx: &ToolContext, id: &str) -> crate::memory::MemoryEntry {
    tool.scoped_manager(ctx)
        .load_project_graph()
        .expect("load graph")
        .get_memory(id)
        .cloned()
        .expect("record exists")
}

#[tokio::test]
async fn memory_update_redacts_secret_content() {
    let _isolated = IsolatedHome::new();
    let project = tempfile::tempdir().expect("project");
    let ctx = test_ctx(project.path().to_path_buf());
    let tool = MemoryTool::new();

    let id = remember(&tool, &ctx, "harmless seed", serde_json::Value::Null).await;
    tool.execute(
        json!({
            "action": "update",
            "id": id,
            "content": "deploy with OPENROUTER_API_KEY=sk-or-v1-abcdefghijklmnopqrstuvwxyz0123456789"
        }),
        ctx.clone(),
    )
    .await
    .expect("update");

    let stored = store_entry(&tool, &ctx, &id);
    assert!(
        stored.content.contains("[REDACTED_SECRET]"),
        "stored content must be redacted, got: {}",
        stored.content
    );
    assert!(
        !stored.content.contains("sk-or-v1-abcdefghijklmnopqrstuvwxyz0123456789"),
        "the secret must never reach the store: {}",
        stored.content
    );
}

#[tokio::test]
async fn memory_remember_rejects_invalid_scope() {
    let _isolated = IsolatedHome::new();
    let project = tempfile::tempdir().expect("project");
    let ctx = test_ctx(project.path().to_path_buf());
    let tool = MemoryTool::new();

    for scope in ["all", "bogus_scope"] {
        let err = tool
            .execute(
                json!({"action": "remember", "content": "fact", "scope": scope}),
                ctx.clone(),
            )
            .await
            .expect_err("remember must reject non-target scope");
        assert!(err.to_string().contains("Unknown scope"), "{err}");
    }
}

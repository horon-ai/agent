//! Issue #60: `read memory://` serves stored records through the read tool.
//!
//! Each test writes memories through the real `memory` tool, then reads them
//! through the real `read` tool, so the assertions cover the observable
//! contract: every field on a record, a newest-first listing, a not-found for an
//! unknown id, and a refusal for a record outside the caller's scopes.

use crate::tool::read::ReadTool;
use crate::tool::{Tool, ToolContext, ToolExecutionMode};
use serde_json::json;

fn test_ctx(working_dir: std::path::PathBuf) -> ToolContext {
    ToolContext {
        session_id: "memory-url-session".to_string(),
        message_id: "memory-url-message".to_string(),
        tool_call_id: "memory-url-call".to_string(),
        working_dir: Some(working_dir),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

struct IsolatedHome {
    _home: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
}

impl IsolatedHome {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("home");
        std::fs::write(home.path().join("config.toml"), "[memory]\nbackend = \"wiki\"\n").expect("select Wiki");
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

fn remembered_id(output: &str) -> String {
    output
        .rsplit_once("[id: ")
        .map(|(_, tail)| tail.trim_end_matches(']').to_string())
        .expect("remember prints the id")
}

async fn remember(ctx: &ToolContext, content: &str, scope: &str, tags: serde_json::Value) -> String {
    let tool = crate::tool::memory::MemoryTool::new();
    let mut input = json!({"action": "remember", "content": content, "scope": scope});
    if !tags.is_null() {
        input["tags"] = tags;
    }
    remembered_id(&tool.execute(input, ctx.clone()).await.expect("remember").output)
}

async fn read(ctx: &ToolContext, file_path: &str) -> anyhow::Result<String> {
    ReadTool::new()
        .execute(json!({"file_path": file_path}), ctx.clone())
        .await
        .map(|output| output.output)
}

#[tokio::test]
async fn memory_url_refuses_records_outside_the_session_scopes() {
    let _isolated = IsolatedHome::new();
    let other_project = tempfile::tempdir().expect("other project");
    let caller_project = tempfile::tempdir().expect("caller project");

    // Written from a different working directory: its project store is not the
    // caller's, so the record must be out of reach rather than served.
    let foreign_ctx = test_ctx(other_project.path().to_path_buf());
    let foreign = remember(
        &foreign_ctx,
        "another project's private note",
        "project",
        serde_json::Value::Null,
    )
    .await;

    let caller_ctx = test_ctx(caller_project.path().to_path_buf());
    let error = read(&caller_ctx, &format!("memory://{foreign}"))
        .await
        .expect_err("an out-of-scope record must not be served");
    assert!(error.to_string().contains("not found"), "{error}");

    let listing = read(&caller_ctx, "memory://").await.expect("listing read");
    assert!(
        !listing.contains(&foreign),
        "the foreign record must not be listed: {listing}"
    );
}

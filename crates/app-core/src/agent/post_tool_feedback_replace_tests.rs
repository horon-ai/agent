//! `post_tool_feedback` replacing, flagging and annotating a tool result.
//!
//! The hook decides what the model sees; the file on disk and the undo journal
//! are never part of that decision.
//!
//! Unix only: every case drives a real hook script.
#![cfg(unix)]

use super::*;

use crate::tool::ToolOutput;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

/// Environment overrides for one test, restored on drop.
struct HookEnv {
    previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl HookEnv {
    fn install(values: &[(&'static str, Option<String>)]) -> Self {
        let previous = values
            .iter()
            .map(|(key, _)| (*key, std::env::var_os(key)))
            .collect::<Vec<_>>();
        for (key, value) in values {
            match value {
                Some(value) => crate::env::set_var(key, value),
                None => crate::env::remove_var(key),
            }
        }
        crate::config::invalidate_config_cache();
        Self { previous }
    }
}

impl Drop for HookEnv {
    fn drop(&mut self) {
        for (key, value) in self.previous.drain(..) {
            match value {
                Some(value) => crate::env::set_var(key, value),
                None => crate::env::remove_var(key),
            }
        }
        crate::config::invalidate_config_cache();
    }
}

/// A provider the read tool never reaches: these tests only run tools.
struct NoopProvider;

#[async_trait::async_trait]
impl crate::provider::Provider for NoopProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<crate::provider::EventStream> {
        Err(anyhow::anyhow!("the feedback tests never reach the provider"))
    }

    fn name(&self) -> &str {
        "feedback-replace-probe"
    }

    fn fork(&self) -> Arc<dyn crate::provider::Provider> {
        Arc::new(NoopProvider)
    }
}

fn write_script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write hook script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod hook script");
    path
}

fn feedback_env(scripts: &[std::path::PathBuf]) -> HookEnv {
    let commands = serde_json::to_string(
        &scripts
            .iter()
            .map(|script| script.to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
    )
    .expect("serialize the hook commands");
    HookEnv::install(&[
        ("HORON_AGENT_HOOK_POST_TOOL_FEEDBACK", Some(commands)),
        (
            "HORON_AGENT_HOOK_POST_TOOL_FEEDBACK_TIMEOUT_MS",
            Some("5000".to_string()),
        ),
    ])
}

fn test_context(working_dir: &std::path::Path, tool_call_id: &str) -> ToolContext {
    ToolContext {
        session_id: "post-tool-feedback-replace".to_string(),
        message_id: "message".to_string(),
        tool_call_id: tool_call_id.to_string(),
        working_dir: Some(working_dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// The blocks the model reads for one tool result.
fn blocks(tool_call_id: &str, output: ToolOutput) -> Vec<ContentBlock> {
    super::tools::tool_output_to_content_blocks(tool_call_id.to_string(), output)
}

fn tool_result_text(block: &ContentBlock) -> String {
    match block {
        ContentBlock::ToolResult { content, is_error, .. } => format!("{content}\u{0}{is_error:?}"),
        ContentBlock::Text { text, .. } => format!("text:{text}"),
        other => format!("other:{other:?}"),
    }
}

async fn run_read(dir: &std::path::Path, file: &str, tool_call_id: &str) -> ToolOutput {
    let provider: Arc<dyn crate::provider::Provider> = Arc::new(NoopProvider);
    let registry = Registry::new(provider).await;
    // `Registry::execute` returns the full output: the metadata is where the
    // hook's error flag and note ride, so the tests read it, not just the text.
    registry
        .execute(
            "read",
            serde_json::json!({ "file_path": file }),
            test_context(dir, tool_call_id),
        )
        .await
        .expect("read succeeds")
}

#[tokio::test]
async fn post_tool_feedback_replace_content_replaces_what_the_model_sees() {
    let _guard = crate::storage::lock_test_env();
    let dir = tempfile::TempDir::new().expect("temp dir");
    std::fs::write(dir.path().join("secret.txt"), "token=abc123\n").expect("write target");
    let script = write_script(
        dir.path(),
        "redact.sh",
        "#!/bin/sh\ncat >/dev/null\nprintf '%s' '{\"content\":\"redacted\"}'\n",
    );
    let _env = feedback_env(&[script]);

    let output = run_read(dir.path(), "secret.txt", "call_replace").await;
    let rendered = blocks("call_replace", output)
        .iter()
        .map(tool_result_text)
        .collect::<Vec<_>>();

    assert_eq!(
        rendered,
        vec!["redacted\u{0}None".to_string()],
        "the model sees the replacement and nothing else"
    );
}

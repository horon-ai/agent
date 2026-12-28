use crate::message::{Message, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::{Registry, ToolContext, ToolExecutionMode};
use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;

struct StubProvider;

#[async_trait]
impl Provider for StubProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        Err(anyhow::anyhow!("the stub provider never completes a request"))
    }

    fn name(&self) -> &str {
        "stub"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(StubProvider)
    }
}

fn context(working_dir: &std::path::Path) -> ToolContext {
    ToolContext {
        session_id: "arg-repair-dispatch".to_string(),
        message_id: "arg-repair-dispatch-message".to_string(),
        tool_call_id: "arg-repair-dispatch-call".to_string(),
        working_dir: Some(working_dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

/// The repair has to happen on the real dispatch path, not just in the helper:
/// a quoted timeout used to fail bash's deserialization.
#[tokio::test]
async fn dispatch_repairs_a_quoted_bash_timeout() {
    let directory = tempfile::tempdir().expect("a temp working directory");
    let registry = Registry::new(Arc::new(StubProvider)).await;
    let output = registry
        .execute(
            "bash",
            json!({ "command": "echo hi", "timeout": "5000" }),
            context(directory.path()),
        )
        .await
        .expect("a quoted timeout must be repaired, not rejected");
    assert!(output.output.contains("hi"), "{}", output.output);
}

/// How other agents' models write a shell call.
#[tokio::test]
async fn dispatch_understands_a_command_sent_the_way_other_agents_do() {
    let directory = tempfile::tempdir().expect("a temp working directory");
    std::fs::create_dir(directory.path().join("sub")).unwrap();
    let registry = Registry::new(Arc::new(StubProvider)).await;
    let output = registry
        .execute(
            "bash",
            json!({ "cmd": ["bash", "-lc", "pwd"], "workdir": "sub", "description": "show the directory" }),
            context(directory.path()),
        )
        .await
        .expect("the call says clearly what to run");
    assert!(output.output.contains("/sub"), "{}", output.output);
    let unclear = registry
        .execute("bash", json!({ "command": ["ls", "-l"] }), context(directory.path()))
        .await;
    assert!(unclear.is_err());
}

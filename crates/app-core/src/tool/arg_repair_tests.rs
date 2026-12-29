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
    registry
        .execute(
            "bash",
            json!({ "cmd": ["bash", "-lc", "echo ok > ran.txt"], "workdir": "sub", "description": "write marker in sub" }),
            context(directory.path()),
        )
        .await
        .expect("the call says clearly what to run");
    assert!(
        directory.path().join("sub").join("ran.txt").exists(),
        "workdir alias must run the command inside sub"
    );
    let unclear = registry
        .execute("bash", json!({ "command": ["ls", "-l"] }), context(directory.path()))
        .await;
    assert!(unclear.is_err());
}

/// The gates read the settled names also when the call is wrong in another way,
/// and the tool then reports that other mistake alone.
#[test]
fn a_settled_name_stays_when_the_rest_cannot_be_repaired() {
    let schema = json!({
        "type": "object",
        "properties": {"action": {"type": "string"}, "command": {"type": "string"}, "intent": {"type": "string"}},
        "required": ["action", "command"],
    });
    let repaired = crate::tool::arg_repair::repair_recorded(&schema, json!({"cmd": "ls", "description": "look"}));
    assert_eq!(repaired.input, json!({"command": "ls", "intent": "look"}));
    assert_eq!(repaired.original, Some(json!({"cmd": "ls", "description": "look"})));
}

/// Argument name repair must not bypass Plan Mode or Approval Mode on tools
/// whose effects depend on the repaired arguments (such as `manage_skill`).
#[tokio::test]
async fn renamed_arguments_cannot_bypass_plan_mode() {
    let directory = tempfile::tempdir().expect("a temp working directory");
    let registry = Registry::new(Arc::new(StubProvider)).await;
    let session_id = format!("plan-bypass-{}", crate::id::new_id("t"));
    crate::plan_mode::set_state(&session_id, crate::plan_mode::PlanState::Planning);
    let ctx = ToolContext {
        session_id: session_id.clone(),
        message_id: "m1".to_string(),
        tool_call_id: "c1".to_string(),
        working_dir: Some(directory.path().to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    };
    let blocked = registry
        .execute("manage_skill", json!({ "Action": "delete", "name": "demo" }), ctx)
        .await;
    crate::plan_mode::clear_state(&session_id);
    let error = blocked.expect_err("repaired mutating manage_skill action must be blocked in Plan Mode");
    assert!(
        error.to_string().to_ascii_lowercase().contains("plan mode"),
        "{error:#}"
    );
}

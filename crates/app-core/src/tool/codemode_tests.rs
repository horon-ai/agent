use super::*;
use crate::tool::Registry;
use std::collections::HashSet;

struct JsonTool;

#[async_trait::async_trait]
impl Tool for JsonTool {
    fn name(&self) -> &str {
        "lookup"
    }

    fn description(&self) -> &str {
        "Return structured data for an id\nMore detail."
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object", "properties": {"id": {"type": "number"}}})
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let id = input["id"].as_i64().unwrap_or_default();
        Ok(ToolOutput::new(json!({ "id": id, "square": id * id }).to_string()))
    }
}

struct TextTool;

#[async_trait::async_trait]
impl Tool for TextTool {
    fn name(&self) -> &str {
        "shout"
    }

    fn description(&self) -> &str {
        "Uppercase text"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::new(
            input["text"].as_str().unwrap_or_default().to_uppercase(),
        ))
    }
}

fn ctx(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "message".to_string(),
        tool_call_id: "codemode-call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    }
}

async fn registry() -> Registry {
    let registry = Registry::empty();
    let mut tools = registry.tools.write().await;
    tools.insert("lookup".to_string(), Arc::new(JsonTool));
    tools.insert("shout".to_string(), Arc::new(TextTool));
    tools.insert(
        "codemode".to_string(),
        Arc::new(CodemodeTool::new(registry.downgrade())),
    );
    drop(tools);
    registry
}

#[tokio::test(flavor = "multi_thread")]
async fn session_policy_applies_inside_scripts() {
    let session = "codemode-policy-test";
    crate::tool::set_session_tool_policy(session, None, HashSet::from(["shout".to_string()]));
    let registry = registry().await;
    let out = registry
        .execute(
            "codemode",
            json!({ "code": "return [listTools().map((t) => t.name), 'shout' in tools];" }),
            ctx(session),
        )
        .await;
    crate::tool::clear_session_tool_policy(session);
    let out = out.expect("codemode runs");
    assert!(!out.output.contains("\"shout\""), "{}", out.output);
    assert!(out.output.contains("false"), "{}", out.output);
}

#[tokio::test(flavor = "multi_thread")]
async fn codemode_rejects_unknown_fields_and_avoids_duplicate_error_prefix() {
    let registry = registry().await;

    let unknown = registry
        .execute(
            "codemode",
            json!({ "code": "return 1;", "timeout_ms": 500 }),
            ctx("codemode-unknown-field"),
        )
        .await
        .expect_err("unknown field timeout_ms must be rejected");
    assert!(
        format!("{unknown:#}").contains("unknown field"),
        "unexpected error: {unknown:#}"
    );

    let ok = registry
        .execute(
            "codemode",
            json!({ "code": "return 2 + 2;", "intent": "add", "accept_large_output": false }),
            ctx("codemode-envelope-fields"),
        )
        .await
        .expect("envelope fields intent and accept_large_output are allowed");
    assert!(ok.output.contains('4'), "{}", ok.output);

    let syntax = registry
        .execute(
            "codemode",
            json!({ "code": "function bad( {" }),
            ctx("codemode-syntax-err"),
        )
        .await
        .expect_err("syntax error with 0 calls should fail");
    let msg = format!("{syntax:#}");
    assert!(
        !msg.starts_with("error:") && !msg.starts_with("Error:"),
        "redundant error prefix: {msg}"
    );
}

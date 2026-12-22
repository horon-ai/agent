//! Behaviour of the `yield` tool and the slot the completion path drains.

use super::{YieldTool, publish_completion};
use crate::tool::{Registry, Tool, ToolContext, ToolExecutionMode};
use serde_json::{Value, json};
use std::sync::Arc;

const FILES_SCHEMA: &str = r#"{
    "type": "object",
    "properties": { "files": { "type": "array", "items": { "type": "string" } } },
    "required": ["files"]
}"#;

fn schema() -> Value {
    serde_json::from_str(FILES_SCHEMA).expect("the fixture schema parses")
}

fn ctx(session_id: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: "test-message".to_string(),
        tool_call_id: "test-call".to_string(),
        working_dir: Some(std::env::temp_dir()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

#[tokio::test]
async fn isolated_registry_keeps_yield_off_the_parent_and_publishes_fields() {
    let parent_session = "yield-parent";
    let child_session = "yield-child";

    let parent = Registry::empty();
    parent
        .register(
            "read".to_string(),
            Arc::new(crate::tool::read::ReadTool::new()) as Arc<dyn Tool>,
        )
        .await;
    let child_registry = parent.with_isolated_tools().await;
    assert!(
        !parent.tool_names().await.iter().any(|name| name == super::YIELD_TOOL),
        "the parent must not see a child-only tool"
    );

    super::prepare(child_session, schema(), super::Contract::WithReport);
    child_registry
        .register(
            super::YIELD_TOOL.to_string(),
            Arc::new(YieldTool::new(&schema())) as Arc<dyn Tool>,
        )
        .await;

    // Dispatch through the registry, the path a model's tool call takes.
    child_registry
        .execute(
            super::YIELD_TOOL,
            json!({"intent": "submitting the result", "data": {"files": ["a"]}}),
            ctx(child_session),
        )
        .await
        .expect("the isolated registry executes yield");

    publish_completion(child_session, parent_session, "the child's final words");

    let projected = parent
        .execute(
            "read",
            json!({"intent": "qa", "file_path": format!("agent://{child_session}/files/0")}),
            ctx(parent_session),
        )
        .await
        .expect("the parent reads the structured field");
    assert_eq!(projected.output, "a");

    let structured = parent
        .execute(
            "read",
            json!({"intent": "qa", "file_path": format!("agent://{child_session}/status")}),
            ctx(parent_session),
        )
        .await
        .expect("the parent reads the structured status");
    assert_eq!(structured.output, "success");

    let text = parent
        .execute(
            "read",
            json!({"intent": "qa", "file_path": format!("agent://{child_session}")}),
            ctx(parent_session),
        )
        .await
        .expect("the parent reads the published text");
    assert_eq!(text.output, "the child's final words");
    assert!(!text.output.contains("warning: child finished without calling yield"));
}

async fn submit(session: &str, input: Value) -> anyhow::Result<crate::tool::ToolOutput> {
    YieldTool::new(&schema()).execute(input, ctx(session)).await
}

#[tokio::test]
async fn a_strict_result_outside_the_schema_becomes_the_failure() {
    let session = "yield-strict";
    super::prepare(session, schema(), super::Contract::Strict);
    for _ in 0..3 {
        submit(session, json!({"data": {"files": "a"}}))
            .await
            .expect_err("invalid");
        assert_eq!(super::take_submitted(session), None, "a retry is still open");
    }
    submit(session, json!({"data": {"files": "a"}}))
        .await
        .expect_err("the last try");
    let ended = super::take_submitted(session).expect("the last try ends the turn");
    assert!(ended.contains("/files"), "{ended}");
    let failure = super::take_answer(session).expect("a slot").expect_err("a failure");
    assert_eq!(failure.to_string(), ended);
}

#[tokio::test]
async fn only_a_complete_submission_ends_a_turn_and_only_once() {
    let session = "yield-ends";
    super::prepare(session, schema(), super::Contract::ResultOnly);
    // Optional parts may still follow a section that already completes the result.
    submit(session, json!({"section": "files", "data": ["a"]}))
        .await
        .expect("a section");
    assert_eq!(super::take_submitted(session), None);
    submit(session, json!({"data": {"files": ["b"]}}))
        .await
        .expect("the result");
    assert_eq!(super::take_submitted(session).as_deref(), Some(r#"{"files":["b"]}"#));
    assert_eq!(super::take_submitted(session), None);

    super::prepare(session, schema(), super::Contract::WithReport);
    submit(session, json!({"data": {"files": ["b"]}}))
        .await
        .expect("the result");
    assert_eq!(super::take_submitted(session), None, "the child still reports in words");
    super::discard(session);
}

#[test]
fn a_missing_result_is_asked_for_twice_unless_the_text_is_one() {
    let session = "yield-owed";
    let owed = |text: &str| super::still_owed(session, || Some(text.to_string()));
    super::prepare(session, schema(), super::Contract::Strict);
    assert!(owed("Done. The files are in {\"files\": [\"a\"]}"));
    assert!(owed("{\"files\": \"a\"}"));
    assert!(!owed("Done."), "the third turn end is accepted as it is");
    assert!(super::take_answer(session).expect("a slot").is_err());

    super::prepare(session, schema(), super::Contract::Strict);
    assert!(!owed("```json\n{\"files\": [\"a\"]}\n```\n"));
    let answer = super::take_answer(session).expect("a slot").expect("an answer");
    assert_eq!(answer, json!({"files": ["a"]}));
}

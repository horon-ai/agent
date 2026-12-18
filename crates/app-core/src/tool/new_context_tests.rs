//! `new_context`: the rollover tool is a mutation, reachable only with the
//! notes it keeps, and one turn records one request.

use super::{NewContextTool, clear_rollover, rollover_pending};
use crate::tool::{Registry, ToolContext, ToolExecutionMode};
use serde_json::json;
use std::sync::Arc;

fn context(session: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "new-context-message".to_string(),
        tool_call_id: "new-context-call".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

#[tokio::test]
async fn new_context_is_refused_in_plan_mode() {
    let registry = Registry::empty();
    registry
        .register("new_context".to_string(), Arc::new(NewContextTool::new()))
        .await;

    let session = "new-context-plan-mode";
    clear_rollover(session);
    crate::plan_mode::clear_state(session);
    crate::plan_mode::set_state(session, crate::plan_mode::PlanState::Planning);
    let refusal = registry
        .execute(
            "new_context",
            json!({"intent": "roll the context over"}),
            context(session),
        )
        .await
        .expect_err("plan mode is read-only, so a rollover must be refused");
    crate::plan_mode::clear_state(session);

    assert_eq!(
        refusal.to_string(),
        crate::plan_mode::block_message("new_context"),
        "the refusal must be the plan-mode message"
    );
    assert!(!rollover_pending(session), "a refused call must not queue a rollover");
}

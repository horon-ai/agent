//! Verdict storage tests.
//!
//! These live apart from the message module's own tests so that adding a case
//! does not push `lib.rs` over its size cap.

use super::*;

#[test]
fn a_stored_tool_result_without_a_verdict_keeps_its_old_bytes() {
    let json = r#"{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"done"}]}"#;
    let message: Message = serde_json::from_str(json).expect("a result stored before verdicts still reads");
    match &message.content[0] {
        ContentBlock::ToolResult { verdict, is_error, .. } => {
            assert_eq!(*verdict, None, "an old result has no verdict to report");
            assert_eq!(*is_error, None);
        }
        other => panic!("expected ToolResult, got {other:?}"),
    }
    assert_eq!(serde_json::to_string(&message).unwrap(), json);
}

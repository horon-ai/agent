use super::*;

/// The signature must also survive session serialization, otherwise a
/// resumed session replays unsigned calls and hits the same 400.
#[test]
fn thought_signature_round_trips_through_session_json() {
    let block = ToolCall {
        id: "toolu_2".to_string(),
        name: "bash".to_string(),
        input: serde_json::json!({"command": "ls"}),
        intent: None,
        thought_signature: Some("SIG_PERSIST".to_string()),
    }
    .to_tool_use_block();

    let json = serde_json::to_string(&block).expect("serialize");
    let restored: ContentBlock = serde_json::from_str(&json).expect("deserialize");

    match restored {
        ContentBlock::ToolUse { thought_signature, .. } => {
            assert_eq!(thought_signature.as_deref(), Some("SIG_PERSIST"))
        }
        other => panic!("expected ToolUse, got {other:?}"),
    }
}

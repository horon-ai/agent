use super::*;
use horon_agent_message_types::Role;

fn message(role: Role, content: Vec<ContentBlock>) -> Message {
    Message {
        role,
        content,
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn call(id: &str) -> Message {
    message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: id.to_owned(),
            name: "read".to_owned(),
            input: serde_json::json!({}),
            thought_signature: None,
        }],
    )
}

fn result(id: &str, content: String, is_error: Option<bool>) -> Message {
    message(
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: id.to_owned(),
            content,
            is_error,
            verdict: None,
        }],
    )
}

fn transcript() -> Vec<Message> {
    let mut messages = vec![
        call("big"),
        result("big", "x".repeat(10_000), None),
        call("small"),
        result("small", "ok".to_owned(), None),
        call("failed"),
        result("failed", "e".repeat(10_000), Some(true)),
    ];
    // Six newer messages are protected, whatever their size.
    for index in 0..3 {
        messages.push(call(&format!("recent-{index}")));
        messages.push(result(&format!("recent-{index}"), "r".repeat(10_000), None));
    }
    messages
}

#[test]
fn a_trim_keeps_every_call_result_pair_and_never_changes_the_original() {
    let original = transcript();
    let before = original.clone();
    let trimmed = apply(&original, TrimPolicy::new(1_000).unwrap()).unwrap();
    assert_eq!(
        serde_json::to_string(&original).unwrap(),
        serde_json::to_string(&before).unwrap()
    );
    assert_eq!(trimmed.len(), original.len());
    let ids = |messages: &[Message]| -> Vec<String> {
        messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|block| match block {
                ContentBlock::ToolUse { id, .. } => Some(id.clone()),
                ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.clone()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(ids(&trimmed), ids(&original));
}

#[test]
fn status_text_names_trim_off_when_active_and_trim_apply_when_off() {
    let policy = TrimPolicy::new(1_000).unwrap();
    let stats = preview(&transcript(), policy);
    let active = status_text(Language::En, Some(policy), policy, &stats);
    assert!(active.contains("The trim is on at 1000 characters"), "{active}");
    assert!(active.contains("`/trim off`"), "{active}");
    assert!(!active.contains("`/trim apply`"), "{active}");

    let inactive = status_text(Language::En, None, policy, &stats);
    assert!(inactive.contains("The trim is off."), "{inactive}");
    assert!(inactive.contains("`/trim apply`"), "{inactive}");
}

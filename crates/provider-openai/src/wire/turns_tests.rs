//! Every shape the agent loop can hand to a strict wire, and the alternating
//! history it becomes.

use super::normalize;
use horon_agent_message_types::{ContentBlock, Message, Role};
use serde_json::json;

// ---------------------------------------------------------------------------
// Builders

fn user_text(text: &str) -> Message {
    Message {
        role: Role::User,
        content: vec![text_block(text)],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn text_block(text: &str) -> ContentBlock {
    ContentBlock::Text {
        text: text.to_string(),
        cache_control: None,
    }
}

fn call(id: &str) -> ContentBlock {
    ContentBlock::ToolUse {
        id: id.to_string(),
        name: "read".to_string(),
        input: json!({ "file_path": "a.txt" }),
        thought_signature: None,
    }
}

fn result(id: &str) -> ContentBlock {
    result_body(id, "done")
}

fn result_body(id: &str, body: &str) -> ContentBlock {
    ContentBlock::ToolResult {
        tool_use_id: id.to_string(),
        content: body.to_string(),
        is_error: None,
        verdict: None,
    }
}

fn assistant_call(id: &str) -> Message {
    assistant_calls(&[id])
}

fn assistant_calls(ids: &[&str]) -> Message {
    Message {
        role: Role::Assistant,
        content: ids.iter().map(|id| call(id)).collect(),
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn user_result(id: &str) -> Message {
    user_blocks(vec![result(id)])
}

fn user_blocks(content: Vec<ContentBlock>) -> Message {
    Message {
        role: Role::User,
        content,
        timestamp: None,
        tool_duration_ms: None,
    }
}

// ---------------------------------------------------------------------------
// Merging

// ---------------------------------------------------------------------------
// Pairing

// ---------------------------------------------------------------------------
// A stored result answers its call wherever the history keeps it

// ---------------------------------------------------------------------------
// Output invariants

#[test]
fn every_call_in_the_output_is_answered() {
    let input = vec![
        assistant_call("call_1"),
        user_result("call_2"),
        assistant_call("call_3"),
        user_text("hi"),
    ];
    let out = normalize(&input);
    let mut calls: Vec<String> = Vec::new();
    let mut answers: Vec<String> = Vec::new();
    for message in &out {
        for block in &message.content {
            match block {
                ContentBlock::ToolUse { id, .. } => calls.push(id.clone()),
                ContentBlock::ToolResult { tool_use_id, .. } => answers.push(tool_use_id.clone()),
                _ => {}
            }
        }
    }
    calls.sort();
    answers.sort();
    assert_eq!(calls, answers, "a call or a result is unpaired in {out:?}");
}

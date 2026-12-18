//! Tests for the shared Markdown transcript renderer.
//!
//! These live in their own file because `agent/messages.rs` is close to the
//! per-file size budget, and the renderer is a leaf: it turns stored messages
//! into text and touches no agent state.

use crate::message::{ContentBlock, Role};
use crate::session::StoredMessage;
use crate::session_export::render_markdown;

fn message(role: Role, content: Vec<ContentBlock>) -> StoredMessage {
    StoredMessage {
        original_input: None,
        arg_repairs: None,
        degradations: None,
        id: "m1".to_string(),
        role,
        content,
        display_role: None,
        turn_start: false,
        timestamp: None,
        tool_duration_ms: None,
        token_usage: None,
    }
}

/// A secret inside a tool result never reaches the transcript.
#[test]
fn export_markdown_redacts_secret_in_tool_result() {
    // Split so the repository secret scanner does not flag the fixture.
    let token = concat!("gh", "p_0123456789abcdefghijklmnopqrstuvwxyz");
    let messages = vec![message(
        Role::Assistant,
        vec![ContentBlock::ToolResult {
            tool_use_id: "call_1".to_string(),
            content: format!("GITHUB_TOKEN={token}"),
            is_error: None,
            verdict: None,
        }],
    )];

    let markdown = render_markdown(&messages);

    assert!(!markdown.contains(token), "the token must be redacted");
    assert!(
        markdown.contains("[REDACTED_SECRET]"),
        "a visible marker replaces the secret"
    );
    assert!(markdown.contains("**Result:**"));
}

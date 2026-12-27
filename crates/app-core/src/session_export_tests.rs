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

/// Internal `<system-reminder>` blocks injected by the harness are omitted from
/// both Markdown and HTML exports while real user/assistant turns stay intact.
#[test]
fn export_omits_internal_system_reminders_in_markdown_and_html() {
    let messages = vec![
        message(
            Role::User,
            vec![ContentBlock::Text {
                text: "<system-reminder>\n# Session Context\nDate: 2026-12-27\n</system-reminder>".to_string(),
                cache_control: None,
            }],
        ),
        message(
            Role::User,
            vec![
                ContentBlock::Text {
                    text: "<system-reminder>\n# Turn context\n</system-reminder>".to_string(),
                    cache_control: None,
                },
                ContentBlock::Text {
                    text: "실제 사용자 질문입니다".to_string(),
                    cache_control: None,
                },
            ],
        ),
        message(
            Role::Assistant,
            vec![ContentBlock::Text {
                text: "응답 완료".to_string(),
                cache_control: None,
            }],
        ),
    ];

    let markdown = render_markdown(&messages);
    let html = crate::session_export_html::render_html(&messages);

    for rendered in [&markdown, &html] {
        assert!(!rendered.contains("Session Context"), "leaked reminder:\n{rendered}");
        assert!(!rendered.contains("Turn context"), "leaked reminder:\n{rendered}");
        assert!(
            rendered.contains("실제 사용자 질문입니다"),
            "missing user text:\n{rendered}"
        );
        assert!(rendered.contains("응답 완료"), "missing assistant text:\n{rendered}");
    }
    assert_eq!(
        markdown.matches("### User").count(),
        1,
        "no empty User header:\n{markdown}"
    );
}

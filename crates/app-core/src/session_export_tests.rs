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
                    text: "실제 사용자 질문입니다\n\n<system-reminder>\nSWARM COMPLETION REPORT REQUIRED\nBefore finishing, call swarm.\n</system-reminder>".to_string(),
                    cache_control: None,
                },
                ContentBlock::Text {
                    text: "예시:\n<system-reminder>quoted</system-reminder>\n닫는 태그 끝 </system-reminder>".to_string(),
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
            !rendered.contains("SWARM COMPLETION REPORT REQUIRED"),
            "leaked trailing swarm reminder:\n{rendered}"
        );
        assert!(
            rendered.contains("실제 사용자 질문입니다"),
            "missing user text:\n{rendered}"
        );
        assert!(
            rendered.contains("닫는 태그 끝"),
            "unmatched trailing closing tag ate user text:\n{rendered}"
        );
        assert!(rendered.contains("응답 완료"), "missing assistant text:\n{rendered}");
    }
    assert_eq!(
        markdown.matches("### User").count(),
        1,
        "no empty User header:\n{markdown}"
    );
}

/// ANSI escape sequences are stripped across Markdown and HTML exports (even
/// when wrapping secrets) and tool results containing triple-backtick diffs use
/// a wider Markdown fence so they never break out of the block.
#[test]
fn export_strips_ansi_escapes_and_widens_markdown_fence_around_backticks() {
    let token = concat!("gh", "p_0123456789abcdefghijklmnopqrstuvwxyz");
    let split_token = format!("{}\x1b[31m{}\x1b[0m", "gh", "p_0123456789abcdefghijklmnopqrstuvwxyz");
    let messages = vec![message(
        Role::Assistant,
        vec![
            ContentBlock::Text {
                text: "\x1b[32m한글응답\x1b[0m \x1b]8;;https://example.com\x07링크\x1b]8;;\x1b\\ \u{9d}8;;https://example.com\u{9c}팔비트\u{9d}8;;\u{9c}"
                    .to_string(),
                cache_control: None,
            },
            ContentBlock::ToolUse {
                id: "call_ansi_arg".to_string(),
                name: "\x1b[33mbash\x1b[0m".to_string(),
                input: serde_json::json!({
                    "command": format!("echo \x1b[31m{token}\x1b[0m {split_token}"),
                }),
                thought_signature: None,
            },
            ContentBlock::ToolResult {
                tool_use_id: "call_diff".to_string(),
                content: format!("\x1b[31m{token}\x1b[0m\nFile diff:\n```diff\n-old\n+new\n```"),
                is_error: None,
                verdict: None,
            },
        ],
    )];

    let markdown = render_markdown(&messages);
    let html = crate::session_export_html::render_html(&messages);

    for rendered in [&markdown, &html] {
        assert!(!rendered.contains('\x1b'), "raw ESC leaked:\n{rendered:?}");
        assert!(!rendered.contains("\\u001b"), "JSON-escaped ESC leaked:\n{rendered}");
        assert!(
            !rendered.contains("[31m") && !rendered.contains("[32m") && !rendered.contains("[33m"),
            "SGR fragment leaked:\n{rendered}"
        );
        assert!(
            !rendered.contains(token) && !rendered.contains("p_0123456789abcdefghijklmnopqrstuvwxyz"),
            "ANSI-wrapped or ANSI-split secret was not redacted:\n{rendered}"
        );
        assert!(
            rendered.contains("한글응답 링크 팔비트"),
            "Korean text damaged across 7-bit/8-bit OSC:\n{rendered}"
        );
        assert!(
            rendered.matches("[REDACTED_SECRET]").count() >= 3,
            "missing redaction markers across tool call and result:\n{rendered}"
        );
    }
    assert!(
        markdown.contains("**Result:**\n````\n"),
        "expected 4-backtick opening fence around embedded ```diff:\n{markdown}"
    );
    assert!(
        markdown.contains("\n```\n````\n"),
        "expected 4-backtick closing fence after embedded ```:\n{markdown}"
    );
}

/// The wire format carries tool results in the user's role. A transcript does
/// not say that the user wrote them.
#[test]
fn export_names_tool_results_apart_from_what_the_user_said() {
    let result = || ContentBlock::ToolResult {
        tool_use_id: "call_1".to_string(),
        content: "hi".to_string(),
        is_error: None,
        verdict: None,
    };
    let said = |text: &str| ContentBlock::Text {
        text: text.to_string(),
        cache_control: None,
    };
    let messages = vec![
        message(Role::User, vec![said("run it")]),
        message(
            Role::User,
            vec![result(), said("<system-reminder>\nnote\n</system-reminder>")],
        ),
        message(Role::User, vec![result(), said("stop there")]),
    ];

    let markdown = render_markdown(&messages);
    let headings: Vec<&str> = markdown.lines().filter(|line| line.starts_with("### ")).collect();
    assert_eq!(headings, ["### User", "### Tool", "### User"], "{markdown}");
    let html = crate::session_export_html::render_html(&messages);
    assert_eq!(html.matches("<h2>Tool</h2>").count(), 1, "{html}");
}

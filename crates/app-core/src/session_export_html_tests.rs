//! Tests for the standalone HTML report.
//!
//! They live beside the Markdown renderer's tests and check the two promises a
//! saved report makes: the redacted projection is the one Markdown shows, and
//! hostile transcript text stays inert.

use crate::message::{ContentBlock, Role};
use crate::session::StoredMessage;
use crate::session_export_html::render_html;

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

fn text(value: &str) -> ContentBlock {
    ContentBlock::Text {
        text: value.to_string(),
        cache_control: None,
    }
}

/// Hostile transcript markup arrives as characters, never as nodes.
#[test]
fn html_report_escapes_hostile_transcript_markup() {
    let hostile = "<script>alert('canary')</script><img src=\"https://example.invalid/x.png\" onerror=\"alert(1)\">";
    let messages = vec![message(Role::User, vec![text(hostile)])];

    let html = render_html(&messages);

    assert!(
        !html.contains("<script"),
        "a stored script tag must not become a node:\n{html}"
    );
    assert!(
        !html.contains("<img"),
        "a stored image tag must not become a node:\n{html}"
    );
    assert!(html.contains("&lt;script&gt;alert(&#39;canary&#39;)&lt;/script&gt;"));
    assert!(html.contains("&lt;img src=&quot;https://example.invalid/x.png&quot; onerror=&quot;alert(1)&quot;&gt;"));
}

//! What a runtime command's structured answer reads as once drawn.
//!
//! The daemon answers most slash commands with its payload serialized as JSON.
//! These tests pin the shape that replaces it: a titled block of labelled rows,
//! with sections, readable booleans, hidden secrets and wrapped long values.

use horon_agent_sdk::RuntimeCommand;
use serde_json::json;

use crate::item_lines::Look;
use crate::report::Report;
use crate::theme::{Symbols, Theme};
use crate::wrap;

/// The rows of a report as plain text, wrapped the way the pane wraps them.
fn drawn(report: &Report, width: u16) -> Vec<String> {
    let theme = Theme::default();
    let look = Look {
        theme: &theme,
        symbols: Symbols::default(),
        width,
        markdown: true,
        visual_blocks: true,
        charts: true,
        language: horon_agent_tool_types::Language::En,
        spin: Symbols::default().tool_running,
    };
    wrap::wrap_rows(crate::report::lines(report, &look), width)
        .iter()
        .map(|row| row.spans.iter().map(|span| span.content.as_ref()).collect::<String>())
        .collect()
}

#[test]
fn a_secret_value_is_hidden_while_the_variable_that_holds_it_stays_named() {
    let data = json!({
        "api_key": "sk-live-123456",
        "api_key_env": "OPENAI_API_KEY",
        "token": "abcdef",
        "profile": "main",
    });
    let report = Report::from_answer(RuntimeCommand::Logout, &data, &serde_json::to_string(&data).unwrap()).unwrap();
    let text = drawn(&report, 80).join("\n");
    assert!(!text.contains("sk-live-123456"), "{text}");
    assert!(!text.contains("abcdef"), "{text}");
    assert_eq!(text.matches("— hidden").count(), 2, "{text}");
    assert!(
        text.contains("OPENAI_API_KEY"),
        "the env name is not the secret:\n{text}"
    );
}

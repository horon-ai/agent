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

fn look(theme: &Theme, width: u16) -> Look<'_> {
    Look {
        theme,
        symbols: Symbols::default(),
        width,
        markdown: true,
        visual_blocks: true,
        charts: true,
        language: horon_agent_tool_types::Language::En,
        spin: Symbols::default().tool_running,
    }
}

/// The rows of a report as plain text, wrapped the way the pane wraps them.
fn text_of(report: &Report, look: &Look<'_>) -> Vec<String> {
    wrap::wrap_rows(crate::report::lines(report, look), look.width)
        .iter()
        .map(|row| row.spans.iter().map(|span| span.content.as_ref()).collect::<String>())
        .collect()
}

fn drawn(report: &Report, width: u16) -> Vec<String> {
    text_of(report, &look(&Theme::default(), width))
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

/// An answer written in Markdown was shown as typed: `###`, `|---|` and `**`.
/// A sentence stays with the caller, which shows it as one line.
#[test]
fn an_answer_in_markdown_is_drawn_and_a_sentence_is_left_alone() {
    let answer = "### Productivity\n\n| Session | Turns |\n|---|---|\n| alpha | 3 |\n\n**Total** 3";
    let report = Report::from_answer(RuntimeCommand::Productivity, &json!({}), answer).unwrap();
    let text = drawn(&report, 60).join("\n");
    assert!(text.contains("Productivity") && text.contains("alpha"), "{text}");
    for marker in ["###", "|---|", "**"] {
        assert!(!text.contains(marker), "{marker} is still shown:\n{text}");
    }
    let sentence = "Usage: /dirs [add|remove] <path>";
    assert!(Report::from_answer(RuntimeCommand::Dirs, &json!({}), sentence).is_none());
}

/// A review's report is Markdown too, and it arrives like the output of a
/// background process, which has to stay as the process wrote it.
#[test]
fn a_childs_report_is_drawn_and_process_output_is_left_alone() {
    let report = Report::from_child("Review by fox (s1) finished\n\n## Findings\n\n- **one** thing").unwrap();
    let text = drawn(&report, 60).join("\n");
    assert!(
        text.contains("Review by fox") && text.contains("one thing") && !text.contains("##"),
        "{text}"
    );
    for output in [
        "build\n\n- **one** thing",
        "Review by fox (s1) finished\n\nNothing to fix.",
    ] {
        assert!(Report::from_child(output).is_none(), "{output}");
    }
}

/// The rest of the client speaks the user's language, and these reports were
/// the one place that did not. A field nobody translated keeps its own name.
#[test]
fn a_report_is_drawn_in_the_language_of_the_client() {
    let data = json!({"enabled": true, "brand_new": "yes", "overrides": {}});
    let report = Report::from_answer(RuntimeCommand::Advisor, &data, &data.to_string()).unwrap();
    let theme = Theme::default();
    let look = Look {
        language: horon_agent_tool_types::Language::Ko,
        ..look(&theme, 60)
    };
    let text = text_of(&report, &look).join("\n");
    assert_eq!(
        text.split_whitespace().collect::<Vec<_>>(),
        ["조언자", "brand", "new", "yes", "사용", "예", "직접", "지정", "—"],
        "{text}"
    );
}

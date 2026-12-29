//! What `/subagents` reads as in the pane: one block per role, labels in the
//! interface language, and the daemon's own summary kept above the roles.

use horon_agent_sdk::RuntimeCommand;
use horon_agent_tool_types::Language;
use serde_json::{Value, json};

use crate::item_lines::Look;
use crate::report::Report;
use crate::theme::{Symbols, Theme};
use crate::wrap;

fn drawn(report: &Report, width: u16, language: Language) -> Vec<String> {
    let theme = Theme::default();
    let look = Look {
        theme: &theme,
        symbols: Symbols::default(),
        width,
        markdown: true,
        visual_blocks: true,
        charts: true,
        language,
        spin: Symbols::default().tool_running,
    };
    wrap::wrap_rows(crate::report::lines(report, &look), width)
        .iter()
        .map(|row| row.spans.iter().map(|span| span.content.as_ref()).collect::<String>())
        .map(|row| row.trim_end().to_string())
        .collect()
}

/// Two roles as the daemon's list answer carries them.
fn list_data() -> Value {
    json!({
        "defaults": {"model": null, "effort": null},
        "subagents": [
            {
                "name": "default", "source": "bundled", "path": "/x/default.md", "builtin": true,
                "description": "Fallback general-purpose subagent",
                "tools": null,
                "model": null, "model_from": "parent",
                "effort": null, "effort_from": "parent",
            },
            {
                "name": "memory", "source": "user", "path": "/x/memory.md", "builtin": true,
                "description": "Saves long-term memory",
                "tools": ["read", "ls", "recall"],
                "model": "gpt-5-mini", "model_from": "subagent setting",
                "effort": "low", "effort_from": "definition",
            },
        ],
    })
}

/// The prose the daemon writes beside that payload.
const LIST_MESSAGE: &str = "default (bundled): Fallback general-purpose subagent\n  model: inherit (parent)\n  effort: inherit (parent)\nmemory (user): Saves long-term memory\n  model: gpt-5-mini (subagent setting)\n  effort: low (definition)\n  tools: read, ls, recall";

#[test]
fn the_list_is_drawn_as_one_block_per_role_in_the_interface_language() {
    let report = Report::from_answer(RuntimeCommand::Subagents, &list_data(), LIST_MESSAGE).unwrap();
    assert_eq!(
        drawn(&report, 80, Language::Ko),
        [
            "하위 작업자 · 2",
            "",
            "• default  기본 제공",
            "  Fallback general-purpose subagent",
            "  모델       상속 · 상위 에이전트",
            "  추론 강도  상속 · 상위 에이전트",
            "",
            "• memory  사용자",
            "  Saves long-term memory",
            "  모델       gpt-5-mini · 하위 에이전트 설정",
            "  추론 강도  low · 정의",
            "  도구       read, ls, recall",
            "",
            "자세히: /subagents show <이름> · 변경: /subagents set <이름> model|effort <값>",
        ]
    );
}

#[test]
fn one_role_keeps_the_daemons_summary_and_shows_its_prompt() {
    let data = json!({
        "name": "reviewer", "source": "user", "path": "/x/reviewer.md", "builtin": false,
        "description": "Reviews a change",
        "tools": ["read", "bash"],
        "model": "m1", "model_from": "definition",
        "effort": "high", "effort_from": "definition",
        "prompt": "Review the diff.\nReport bugs first.",
    });
    let message = "Updated \"reviewer\": /x/reviewer.md\nreviewer (user): Reviews a change\n  model: m1 (definition)\n  effort: high (definition)\n  tools: read, bash\nprompt:\nReview the diff.\nReport bugs first.";
    let report = Report::from_answer(RuntimeCommand::Subagents, &data, message).unwrap();
    assert_eq!(
        drawn(&report, 80, Language::En),
        [
            "Subagents",
            "Updated \"reviewer\": /x/reviewer.md",
            "",
            "• reviewer  user",
            "  Reviews a change",
            "  model   m1 · definition",
            "  effort  high · definition",
            "  tools   read, bash",
            "  prompt",
            "    Review the diff.",
            "    Report bugs first.",
        ]
    );
}

#[test]
fn a_long_value_wraps_under_its_value_column() {
    let report = Report::from_answer(RuntimeCommand::Subagents, &list_data(), LIST_MESSAGE).unwrap();
    let rows = drawn(&report, 24, Language::En);
    let tools = rows.iter().position(|row| row.starts_with("  tools")).unwrap();
    assert_eq!(rows[tools], "  tools   read, ls,");
    assert_eq!(rows[tools + 1], "          recall");
}

#[test]
fn an_answer_without_role_data_keeps_the_daemons_words() {
    assert!(Report::from_answer(RuntimeCommand::Subagents, &json!({}), LIST_MESSAGE).is_none());
}

#[test]
fn role_notes_from_daemon_data_are_rendered_under_the_role() {
    let data = json!({
        "name": "reviewer", "source": "user", "path": "/x/reviewer.md", "builtin": false,
        "description": "Reviews a change",
        "tools": ["read", "Glob"],
        "without": ["write", "edit", "bash"],
        "notes": [
            "\"Glob\" gives a `task` subagent nothing: it has no such tool"
        ],
        "model": null, "model_from": "parent",
        "effort": null, "effort_from": "parent",
    });
    let report = Report::from_answer(RuntimeCommand::Subagents, &data, "reviewer (user): Reviews a change").unwrap();
    let en_rows = drawn(&report, 120, Language::En);
    assert!(
        en_rows.iter().any(|row| row.contains("without  write, edit, bash")),
        "{en_rows:?}"
    );
    assert!(
        en_rows
            .iter()
            .any(|row| row.contains("\"Glob\" gives a `task` subagent nothing")),
        "{en_rows:?}"
    );
    let ko_rows = drawn(&report, 120, Language::Ko);
    assert!(
        ko_rows.iter().any(|row| row.contains("제외 도구  write, edit, bash")),
        "{ko_rows:?}"
    );
}

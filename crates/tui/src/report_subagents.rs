//! `/subagents`, drawn as one block per role instead of the daemon's prose.
//!
//! The daemon answers `/subagents` with `data` (the same fields
//! `horon agents list --json` prints) and a message written for a plain
//! terminal. The message repeats every field as `model: inherit (parent)` and
//! is English whatever the interface language. This view reads `data`, keeps
//! only the message's own sentences (a summary such as `Created "x": <path>`
//! or the untrusted-workspace notice), and lays each role out with its name
//! first and the model, effort and tools rows aligned under it.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::i18n::{self, UiKey};
use crate::item_lines::Look;
use crate::wrap::Indented;

/// Columns a role's rows sit under its name.
const INDENT: usize = 2;
/// Spaces between a row's label and its value.
const GAP: usize = 2;

/// The `/subagents` answer, ready to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Roles {
    /// The message's own sentences, shown above the roles.
    notes: Vec<String>,
    roles: Vec<Role>,
    /// Whether the answer is the whole list rather than one role.
    listing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Role {
    name: String,
    /// Where the definition came from; absent when the daemon did not say.
    source: Option<String>,
    description: Option<String>,
    model: Option<String>,
    model_from: String,
    effort: Option<String>,
    effort_from: Option<String>,
    /// `None` when the role may use every tool.
    tools: Option<Vec<String>>,
    /// Tools removed from the role by `disallowedTools`.
    without: Vec<String>,
    /// Warnings about header keys or tools that have no effect here.
    notes: Vec<String>,
    /// Present only when one role was shown.
    prompt: Option<String>,
}

impl Roles {
    /// Read an answer, or `None` when `data` is not a `/subagents` payload.
    pub(crate) fn from_answer(data: &Value, message: &str) -> Option<Self> {
        let (roles, listing) = match data.get("subagents") {
            Some(Value::Array(items)) => (items.iter().filter_map(Role::from_value).collect(), true),
            Some(_) => return None,
            None => (vec![Role::from_value(data)?], false),
        };
        Some(Self {
            notes: notes(message, &roles),
            roles,
            listing,
        })
    }
}

impl Role {
    fn from_value(value: &Value) -> Option<Self> {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        // `model_from` is what tells a role apart from any other object with
        // a name: every entry the daemon writes carries it.
        let model_from = text("model_from")?;
        Some(Self {
            name: text("name")?,
            source: text("source"),
            description: text("description"),
            model: text("model"),
            model_from,
            effort: text("effort"),
            effort_from: text("effort_from"),
            tools: value
                .get("tools")
                .and_then(Value::as_array)
                .map(|tools| tools.iter().filter_map(Value::as_str).map(str::to_string).collect()),
            without: value
                .get("without")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|tool| !tool.is_empty())
                        .map(str::to_string)
                        .collect()
                }),
            notes: value
                .get("notes")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|note| !note.is_empty())
                        .map(str::to_string)
                        .collect()
                }),
            prompt: value.get("prompt").and_then(Value::as_str).map(str::to_string),
        })
    }
}

/// The message lines written before the first role's own block.
///
/// Each role's block starts with `name (source)`; everything above the first
/// one is a sentence the daemon wrote about the answer as a whole.
fn notes(message: &str, roles: &[Role]) -> Vec<String> {
    let first = roles
        .first()
        .and_then(|role| role.source.as_ref().map(|source| format!("{} ({source})", role.name)));
    message
        .lines()
        .take_while(|line| first.as_deref().is_none_or(|head| !line.starts_with(head)))
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// The lines the roles are drawn with.
pub(crate) fn lines(view: &Roles, look: &Look<'_>) -> Vec<Indented> {
    let lang = look.language;
    let accent = Style::default().fg(look.theme.core.accent).add_modifier(Modifier::BOLD);
    let strong = Style::default().fg(look.theme.core.text).add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(look.theme.core.muted);
    let plain = Style::default().fg(look.theme.core.text);
    let warning = Style::default().fg(look.theme.core.warning);

    let labels = [
        i18n::ui(lang, UiKey::RolesModel),
        i18n::ui(lang, UiKey::RolesEffort),
        i18n::ui(lang, UiKey::RolesTools),
    ];
    let without_label = without_label(lang);
    let any_without = view.roles.iter().any(|role| !role.without.is_empty());
    let label_width = labels
        .iter()
        .map(|label| label.width())
        .chain(any_without.then_some(without_label.width()))
        .max()
        .unwrap_or(0);
    let value_column = INDENT + label_width + GAP;
    let label_span = |label: &str| {
        let pad = " ".repeat(label_width.saturating_sub(label.width()) + GAP);
        Span::styled(format!("{}{label}{pad}", " ".repeat(INDENT)), muted)
    };

    let mut out = Vec::with_capacity(view.roles.len() * 6 + view.notes.len() + 3);
    let mut title = vec![Span::styled(
        i18n::ui(lang, UiKey::SubagentsHeading).to_string(),
        accent,
    )];
    if view.listing {
        title.push(Span::styled(
            format!(" {} {}", look.symbols.separator, view.roles.len()),
            muted,
        ));
    }
    out.push(Indented::plain(Line::from(title)));
    for note in &view.notes {
        out.push(Indented::plain(Line::from(Span::styled(
            note.clone(),
            muted.add_modifier(Modifier::ITALIC),
        ))));
    }

    let bullet = look.symbols.bullet;
    let bullet_columns = bullet.width() + 1;
    for role in &view.roles {
        out.push(Indented::plain(Line::default()));
        let mut head = vec![
            Span::styled(format!("{bullet} "), accent),
            Span::styled(role.name.clone(), strong),
        ];
        if let Some(source) = &role.source {
            head.push(Span::styled(format!("  {}", source_label(lang, source)), muted));
        }
        out.push(Indented::new(Line::from(head), bullet_columns));
        if let Some(description) = &role.description {
            out.push(Indented::new(
                Line::from(vec![
                    Span::raw(" ".repeat(INDENT)),
                    Span::styled(description.clone(), plain),
                ]),
                INDENT,
            ));
        }
        for (label, value, from) in [
            (labels[0], role.model.as_deref(), Some(role.model_from.as_str())),
            (labels[1], role.effort.as_deref(), role.effort_from.as_deref()),
        ] {
            let mut spans = vec![label_span(label)];
            match value {
                Some(value) => spans.push(Span::styled(value.to_string(), plain)),
                None => spans.push(Span::styled(i18n::ui(lang, UiKey::RolesInherit).to_string(), muted)),
            }
            if let Some(from) = from {
                spans.push(Span::styled(
                    format!(" {} {}", look.symbols.separator, origin_label(lang, from)),
                    muted,
                ));
            }
            out.push(Indented::new(Line::from(spans), value_column));
        }
        if let Some(tools) = &role.tools {
            out.push(Indented::new(
                Line::from(vec![label_span(labels[2]), Span::styled(tools.join(", "), plain)]),
                value_column,
            ));
        }
        if !role.without.is_empty() {
            out.push(Indented::new(
                Line::from(vec![
                    label_span(without_label),
                    Span::styled(role.without.join(", "), warning),
                ]),
                value_column,
            ));
        }
        for note in &role.notes {
            out.push(Indented::new(
                Line::from(vec![Span::raw(" ".repeat(INDENT)), Span::styled(note.clone(), warning)]),
                INDENT,
            ));
        }
        if let Some(prompt) = role
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|prompt| !prompt.is_empty())
        {
            out.push(Indented::new(
                Line::from(vec![
                    Span::raw(" ".repeat(INDENT)),
                    Span::styled(i18n::ui(lang, UiKey::RolesPrompt).to_string(), muted),
                ]),
                INDENT,
            ));
            for row in prompt.lines() {
                out.push(Indented::new(
                    Line::from(vec![
                        Span::raw(" ".repeat(INDENT * 2)),
                        Span::styled(row.to_string(), plain),
                    ]),
                    INDENT * 2,
                ));
            }
        }
    }
    if view.listing && !view.roles.is_empty() {
        out.push(Indented::plain(Line::default()));
        let hint = crate::look::adapt_chrome(i18n::ui(lang, UiKey::RolesHint), &look.symbols).into_owned();
        out.push(Indented::plain(Line::from(Span::styled(hint, muted))));
    }
    out
}

/// Label for tools removed by `disallowedTools`, in the interface language.
fn without_label(lang: horon_agent_tool_types::Language) -> &'static str {
    match lang {
        horon_agent_tool_types::Language::En => "without",
        horon_agent_tool_types::Language::Ko => "제외 도구",
        horon_agent_tool_types::Language::Jp => "除外ツール",
        horon_agent_tool_types::Language::Zh => "排除工具",
        horon_agent_tool_types::Language::Es => "sin",
    }
}

/// Where a definition was found, in the interface language.
fn source_label(lang: horon_agent_tool_types::Language, source: &str) -> String {
    let key = match source {
        "bundled" => UiKey::RolesSourceBundled,
        "user" => UiKey::RolesSourceUser,
        "project" => UiKey::RolesSourceProject,
        other => return other.to_string(),
    };
    i18n::ui(lang, key).to_string()
}

/// Which layer chose a model or effort, in the interface language.
fn origin_label(lang: horon_agent_tool_types::Language, origin: &str) -> String {
    let key = match origin {
        "subagent setting" => UiKey::RolesFromSetting,
        "definition" => UiKey::RolesFromDefinition,
        "session" => UiKey::RolesFromSession,
        "task default" => UiKey::RolesFromTaskDefault,
        "parent" => UiKey::RolesFromParent,
        other => return other.to_string(),
    };
    i18n::ui(lang, key).to_string()
}

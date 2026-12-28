//! The cards drawn above the dock while the harness waits for an answer: an
//! approval and a question.
//!
//! Both are rail cards. An approval is a waiting card: the warning rail, the
//! waiting face, the tool's name, the whole command and the keys that answer
//! it. A question keeps the accent rail and lists its options, the chosen ones
//! marked. Every row is built here, already wrapped and padded to the pane's
//! width, so [`super::prompt_rows`] counts the rows the frame has to reserve
//! and the frame can tell when they would not fit.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::App;
use crate::i18n::{self, ScreenKey, UiKey};
use crate::look::{self, Phase};
use crate::prompts::{self, Approval, Ask, Prompt};
use crate::theme::{Symbols, Theme};
use crate::wrap::{self, Sides};

/// Columns the rows of a card's body keep under its first column.
const BODY_INDENT: usize = 2;

/// Rows a question leaves to the conversation and the draft when it draws the
/// notes of its options.
const BESIDE_NOTES: usize = 8;

/// The rows of the prompt on screen, empty when there is none.
///
/// The notes under a question's options are the first thing a screen of
/// `height` rows gives up, so the options and the keys always fit before them.
pub(super) fn rows(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    match &app.prompt {
        Some(Prompt::Approval(approval)) => approval_rows(app, approval, width),
        Some(Prompt::Ask(ask)) => {
            let noted = ask_rows(app, ask, width, true);
            if noted.len() + BESIDE_NOTES <= usize::from(height) {
                noted
            } else {
                ask_rows(app, ask, width, false)
            }
        }
        None => Vec::new(),
    }
}

/// `rows` between `sides`, each broken to the card's inner width.
///
/// A row is a line and the columns its continuation rows keep. Every row is
/// padded to the pane's edge in the card's fill, so a tinted face reaches it
/// however the text wrapped.
fn enclose(rows: Vec<(Line<'static>, usize)>, sides: Sides, width: u16) -> Vec<Line<'static>> {
    let inner = sides.inner(usize::from(width));
    let mut out = Vec::with_capacity(rows.len());
    for (line, indent) in rows {
        for row in wrap::wrap_indented(&line, inner, indent) {
            let used = look::spans_width(&row.spans);
            let mut spans = Vec::with_capacity(row.spans.len() + 3);
            spans.push(Span::styled(sides.edge, sides.style));
            spans.push(blank(sides.pad, sides.fill));
            spans.extend(row.spans.into_iter().map(|mut span| {
                span.style = sides.fill.patch(span.style);
                span
            }));
            spans.push(blank(inner.saturating_sub(used) + sides.pad, sides.fill));
            out.push(Line::from(spans));
        }
    }
    out
}

/// `columns` blank columns in `style`.
fn blank(columns: usize, style: Style) -> Span<'static> {
    let mut span = wrap::padding(columns);
    span.style = style;
    span
}

fn approval_rows(app: &App, approval: &Approval, width: u16) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let symbols = &app.symbols;
    let lang = app.language;
    let phase = Phase::Waiting;
    let sides = look::rail_sides(symbols, Style::default().fg(phase.rail_color(theme)), phase.face(theme));
    let inner = sides.inner(usize::from(width));
    let state = Style::default().fg(phase.color(theme));
    let muted = Style::default().fg(theme.core.muted);
    let text = Style::default().fg(theme.core.text);

    let title = vec![
        Span::styled(phase.glyph(symbols, app.spin()), state),
        Span::raw(" "),
        Span::styled(
            i18n::screen(lang, ScreenKey::ApprovalNeeded),
            state.add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {} ", symbols.separator), muted),
        Span::styled(approval.action.clone(), text.add_modifier(Modifier::BOLD)),
    ];
    let waiting = app.waiting_prompts.len();
    let mut card: Vec<(Line<'static>, usize)> = Vec::with_capacity(6);
    if waiting == 0 {
        card.push((Line::from(title), BODY_INDENT));
    } else {
        let more = i18n::ui(lang, UiKey::PromptMoreWaiting)
            .trim()
            .replace("{n}", &waiting.to_string());
        let right = vec![Span::styled(more, muted)];
        if look::spans_width(&title) + look::spans_width(&right) < inner {
            card.push((look::split_row(title, right, inner, sides.fill, symbols.ellipsis), 0));
        } else {
            // Neither the title nor the count is cut: the count takes its own row.
            card.push((Line::from(title), BODY_INDENT));
            card.push((Line::from(right), 0));
        }
    }

    // The command is the thing being approved, so it is drawn whole: it wraps
    // and never ends in an ellipsis. Split on embedded line breaks so multi-line
    // commands stay on separate rows instead of having `\n` dropped by wrap.
    if let Some(target) = app.transcript.approval_target(approval) {
        if approval.action == "bash" {
            for (index, line_text) in target.lines().enumerate() {
                let prefix = if index == 0 { "$ " } else { "  " };
                let mut spans = vec![Span::styled(prefix, muted)];
                spans.extend(crate::shell_highlight::line(line_text, true, theme).0);
                card.push((Line::from(spans), BODY_INDENT));
            }
        } else {
            for line_text in target.lines() {
                card.push((Line::from(Span::styled(line_text.to_string(), text)), 0));
            }
        }
    }

    if app.window_open() {
        card.push((
            Line::from(Span::styled(i18n::help_catalog::close_to_answer(lang), muted)),
            0,
        ));
    } else {
        let chips = prompts::approval_chips(&app.bindings, lang);
        for row in chip_rows(&chips, inner, theme) {
            card.push((Line::from(row), 0));
        }
    }
    enclose(card, sides, width)
}

/// Key chips as rows no wider than `width`: a chip that does not fit the row
/// goes to the next, whole.
fn chip_rows(chips: &[(String, &'static str)], width: usize, theme: &Theme) -> Vec<Vec<Span<'static>>> {
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    let mut row: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    for (key, label) in chips {
        let chip = look::key_chip(key, label, theme);
        let cells = look::spans_width(&chip);
        if !row.is_empty() && used + 2 + cells > width {
            rows.push(std::mem::take(&mut row));
            used = 0;
        }
        if !row.is_empty() {
            row.push(Span::raw("  "));
            used += 2;
        }
        row.extend(chip);
        used += cells;
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

fn ask_rows(app: &App, ask: &Ask, width: u16, notes: bool) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let symbols = &app.symbols;
    let lang = app.language;
    let face = theme
        .depth
        .has_backgrounds()
        .then_some(theme.surface.surface)
        .filter(|color| *color != ratatui::style::Color::Reset);
    let sides = look::rail_sides(symbols, Style::default().fg(theme.core.accent), face);
    let inner = sides.inner(usize::from(width));
    let accent = Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(theme.core.muted);
    let text = Style::default().fg(theme.core.text);
    let Some(question) = ask.question() else {
        return Vec::new();
    };

    let mut card: Vec<(Line<'static>, usize)> = Vec::with_capacity(question.options.len() + 4);
    let title = vec![
        Span::styled("? ", accent),
        Span::styled(i18n::screen(lang, ScreenKey::PromptQuestion), accent),
    ];
    // A single question has no counter: the right side stays empty.
    let counter = if ask.questions.len() > 1 {
        vec![Span::styled(
            format!("({}/{})", ask.current + 1, ask.questions.len()),
            muted,
        )]
    } else {
        Vec::new()
    };
    card.push((look::split_row(title, counter, inner, sides.fill, symbols.ellipsis), 0));
    let header = match &question.header {
        Some(header) => format!("{header}: {}", question.question),
        None => question.question.clone(),
    };
    let header_style = text.add_modifier(Modifier::BOLD);
    for line_text in header.lines() {
        card.push((Line::from(Span::styled(line_text.to_string(), header_style)), 0));
    }

    let chosen = ask.chosen.get(ask.current);
    let recommended = i18n::ui(lang, UiKey::PromptRecommended);
    for (index, option) in question.options.iter().enumerate() {
        let picked = chosen.is_some_and(|held| held.contains(&option.label));
        let mark = if question.recommended == Some(index) {
            recommended
        } else {
            ""
        };
        let flat_label = if option.label.contains(['\n', '\r']) {
            option.label.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            option.label.clone()
        };
        let row = OptionRow {
            number: index + 1,
            label: &flat_label,
            recommended: mark,
            picked,
            multi: question.multi,
        };
        let (line, indent) = option_row(&row, theme, symbols, inner);
        card.push((line, indent));
        // What the model wrote about the option, under its label.
        if let Some(note) = option.description.as_deref().map(str::trim)
            && notes
            && !note.is_empty()
        {
            let under = indent + 3;
            for note_line in note.lines() {
                let spans = vec![wrap::padding(under), Span::styled(note_line.to_string(), muted)];
                card.push((Line::from(spans), under));
            }
        }
    }
    let hint = if app.window_open() {
        i18n::help_catalog::close_to_answer(lang).to_string()
    } else {
        prompts::ask_hint(&app.bindings, question, lang)
    };
    if !hint.is_empty() {
        card.push((Line::from(Span::styled(hint, muted)), 0));
    }
    let waiting = app.waiting_prompts.len();
    if waiting > 0 {
        let more = i18n::ui(lang, UiKey::PromptMoreWaiting)
            .trim()
            .replace("{n}", &waiting.to_string());
        card.push((Line::from(Span::styled(more, muted)), 0));
    }
    enclose(card, sides, width)
}

/// What one option of a question is drawn from.
struct OptionRow<'a> {
    number: usize,
    label: &'a str,
    /// The recommended mark, empty when the option is not.
    recommended: &'a str,
    picked: bool,
    multi: bool,
}

/// One option: `1. label`, with the rail and the selection style when it is
/// chosen, and a checkbox in front of it when the question takes several.
fn option_row(option: &OptionRow<'_>, theme: &Theme, symbols: &Symbols, inner: usize) -> (Line<'static>, usize) {
    let OptionRow {
        number,
        label,
        recommended,
        picked,
        multi,
    } = *option;
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(6);
    spans.push(if picked {
        Span::styled(symbols.rail, Style::default().fg(theme.core.accent))
    } else {
        Span::raw(" ")
    });
    spans.push(Span::raw(" "));
    if multi {
        let (mark, color) = if picked {
            (symbols.check_on, theme.core.accent)
        } else {
            (symbols.check_off, theme.core.muted)
        };
        spans.push(Span::styled(mark, Style::default().fg(color)));
        spans.push(Span::raw(" "));
    }
    let indent = look::spans_width(&spans);
    spans.push(Span::styled(
        format!("{number}. {label}"),
        Style::default().fg(theme.core.text),
    ));
    if !recommended.is_empty() {
        spans.push(Span::styled(
            recommended.to_string(),
            Style::default().fg(theme.core.muted),
        ));
    }
    if picked {
        let used = look::spans_width(&spans);
        spans.push(Span::raw(" ".repeat(inner.saturating_sub(used))));
        for span in &mut spans {
            span.style = theme.selected().patch(span.style).add_modifier(Modifier::BOLD);
        }
    }
    (Line::from(spans), indent)
}

#[cfg(test)]
mod multiline_tests {
    use super::*;
    use horon_agent_tool_types::{AskOption, AskQuestion, Language};

    #[test]
    fn ask_card_preserves_multiline_question_and_option_description_rows() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut app = App::new("test".to_string(), rx);
        app.language = Language::Ko;
        app.prompt = Some(Prompt::ask(
            "ask_multi".to_string(),
            vec![AskQuestion {
                id: Some("q1".to_string()),
                header: Some("배포 확인".to_string()),
                question: "첫째줄 안내입니다.\n둘째줄 질문입니다.".to_string(),
                options: vec![AskOption {
                    label: "옵션하나".to_string(),
                    description: Some("설명첫째줄\n설명둘째줄".to_string()),
                }],
                multi: false,
                recommended: None,
            }],
        ));
        let rendered: Vec<String> = rows(&app, 80, 30)
            .into_iter()
            .map(|line| {
                line.spans
                    .into_iter()
                    .map(|span| span.content.into_owned())
                    .collect::<String>()
            })
            .collect();
        let joined = rendered.join("\n");
        assert!(
            !joined.contains("안내입니다.둘째줄"),
            "newlines in question must not be smashed together:\n{joined}"
        );
        assert!(
            !joined.contains("설명첫째줄설명둘째줄"),
            "newlines in option description must not be smashed together:\n{joined}"
        );
        assert!(
            rendered.iter().any(|row| row.contains("첫째줄 안내입니다.")),
            "{joined}"
        );
        assert!(
            rendered.iter().any(|row| row.contains("둘째줄 질문입니다.")),
            "{joined}"
        );
        assert!(rendered.iter().any(|row| row.contains("설명첫째줄")), "{joined}");
        assert!(rendered.iter().any(|row| row.contains("설명둘째줄")), "{joined}");
    }

    /// The keys on screen are the ones that work right now.
    #[test]
    fn a_waiting_prompt_names_only_keys_that_answer() {
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut app = App::new("test".to_string(), rx);
        app.prompt = Some(Prompt::approval("r1".to_string(), "bash".to_string()));
        let text = |spans: Vec<Span<'static>>| -> String { spans.iter().map(|span| &*span.content).collect() };
        let card = |app: &App| -> String { rows(app, 80, 30).into_iter().map(|line| text(line.spans)).collect() };
        let footer = |app: &App, running: bool| text(crate::dock::frame::hint_chips(app, running, 60));
        assert!(card(&app).contains("y allow"), "{}", card(&app));
        assert_eq!(footer(&app, true), "ctrl+c stop");
        assert_eq!(footer(&app, false), "");

        // Under a prompt with only a local shell running (no pending turn), ctrl+c
        // would quit the client instead of stopping the shell, so do not advertise it.
        app.local_shell = true;
        assert_eq!(footer(&app, false), "");
        app.local_shell = false;

        app.info = Some(crate::overlays::info::InfoOverlay::new("title", "text"));
        assert!(
            card(&app).contains("close the window above to answer"),
            "{}",
            card(&app)
        );
        assert_eq!(footer(&app, true), "");

        // Ask cards behind an open overlay also tell the user to close the window first.
        app.prompt = Some(Prompt::ask(
            "a1".to_string(),
            vec![AskQuestion {
                id: Some("q1".to_string()),
                header: None,
                question: "Pick one".to_string(),
                options: vec![AskOption {
                    label: "yes".to_string(),
                    description: None,
                }],
                multi: false,
                recommended: None,
            }],
        ));
        assert!(
            card(&app).contains("close the window above to answer"),
            "{}",
            card(&app)
        );

        // Even with no prompt, an open overlay owns keys so dock-border chips stay empty.
        app.prompt = None;
        assert_eq!(footer(&app, true), "");
        assert_eq!(footer(&app, false), "");
    }
}

//! The `/context` report: what fills the context window, as the daemon priced it.
//!
//! The command answers with the next request's own material — the system prompt,
//! the tool catalog and the visible conversation — and with token estimates for
//! each part. That payload is far too large to read as text: this module keeps
//! the numbers and drops the text, so the transcript draws a breakdown sized to
//! the pane instead of a screenful of JSON.
//!
//! Every number here is an estimate from the daemon's estimator, not the
//! provider's usage report, so the header and the docs say so.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::i18n::{self, NoticeKey};
use crate::item_lines::Look;
use crate::statusline::compact;
use crate::wrap::Indented;

/// Columns between the left edge and a row's label.
const INDENT: usize = 2;
/// Columns kept empty between the label, the count and the bar.
const GAP: usize = 1;
/// The narrowest bar worth drawing; below it the rows carry counts only.
const MIN_BAR: usize = 4;

/// What the daemon reported about the next request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextReport {
    /// Estimated tokens of the system prompt.
    pub system: u64,
    /// Estimated tokens of the tool schemas the request puts in the prompt.
    pub tools: u64,
    /// Tools in that catalog.
    pub tool_count: usize,
    /// Tools deferred out of the prompt, which cost nothing until one is loaded.
    pub deferred_count: usize,
    /// Estimated tokens of the visible conversation.
    pub messages: u64,
    /// Messages in that conversation.
    pub message_count: usize,
    /// Tokens the model can hold, or zero when the build does not know.
    pub window: u64,
}

impl ContextReport {
    /// Read the numbers out of a runtime command's `data` object.
    ///
    /// `None` means the payload carries no breakdown, which is what a daemon
    /// older than the field sends: the caller then shows the command's message
    /// rather than an empty panel.
    pub fn from_data(data: &serde_json::Value) -> Option<Self> {
        let tokens = data.get("tokens")?;
        let count = |value: &serde_json::Value| value.as_u64().unwrap_or(0);
        let count_usize = |value: &serde_json::Value| usize::try_from(count(value)).unwrap_or(usize::MAX);
        let report = Self {
            system: count(&tokens["system"]["total"]),
            tools: count(&tokens["tools"]["total"]),
            tool_count: count_usize(&tokens["tools"]["count"]),
            deferred_count: count_usize(&tokens["tools"]["deferred_count"]),
            messages: count(&tokens["messages"]["total"]),
            message_count: count_usize(&tokens["messages"]["count"]),
            // Read from the breakdown so one object answers every question; the
            // window the command reports beside it is the same number.
            window: count(&tokens["context_window"]),
        };
        Some(report)
    }

    /// Estimated tokens the next request spends before the model answers.
    pub fn used(&self) -> u64 {
        self.system.saturating_add(self.tools).saturating_add(self.messages)
    }

    /// The share of the window in use, or `None` when the window is unknown.
    pub fn percent(&self) -> Option<u64> {
        if self.window == 0 {
            return None;
        }
        Some(self.used().saturating_mul(100) / self.window)
    }

    /// The rows under the header, in the order the pane draws them.
    fn rows(&self, lang: horon_agent_tool_types::Language, separator: &str) -> Vec<Row> {
        let mut rows = vec![
            Row {
                label: i18n::notice(lang, NoticeKey::ContextSystemPrompt).to_string(),
                tokens: self.system,
                free: false,
            },
            Row {
                label: match self.tool_count {
                    0 => i18n::notice(lang, NoticeKey::ContextTools).to_string(),
                    count => format!("{} {separator} {count}", i18n::notice(lang, NoticeKey::ContextTools)),
                },
                tokens: self.tools,
                free: false,
            },
            Row {
                label: match self.message_count {
                    0 => i18n::notice(lang, NoticeKey::ContextMessages).to_string(),
                    count => format!("{} {separator} {count}", i18n::notice(lang, NoticeKey::ContextMessages)),
                },
                tokens: self.messages,
                free: false,
            },
        ];
        if let Some(deferred) = Some(self.deferred_count).filter(|count| *count > 0) {
            rows[1]
                .label
                .push_str(&i18n::notice(lang, NoticeKey::ContextDeferred).replace("{n}", &deferred.to_string()));
        }
        if self.window > 0 {
            rows.push(Row {
                label: i18n::notice(lang, NoticeKey::ContextFree).to_string(),
                tokens: self.window.saturating_sub(self.used()),
                free: true,
            });
        }
        rows
    }
}

/// One measured line of the report.
struct Row {
    label: String,
    tokens: u64,
    free: bool,
}

/// The lines the report is drawn with.
pub(crate) fn lines(report: &ContextReport, look: &Look<'_>) -> Vec<Indented> {
    let muted = look.theme.core.muted;
    let rows = report.rows(look.language, look.symbols.separator);
    let label_width = rows.iter().map(|row| row.label.width()).max().unwrap_or(0);
    let counts: Vec<String> = rows.iter().map(|row| compact(row.tokens)).collect();
    let count_width = counts.iter().map(|count| count.width()).max().unwrap_or(0);
    let width = usize::from(look.width);
    let bar_width = width.saturating_sub(INDENT + label_width + GAP + count_width + GAP);
    let bar_width = if bar_width >= MIN_BAR { bar_width } else { 0 };

    let mut lines: Vec<Indented> = Vec::with_capacity(rows.len() + 1);
    lines.push(Indented::plain(header(report, look)));
    for (row, count) in rows.iter().zip(counts) {
        let label_pad = label_width.saturating_sub(row.label.width()) + GAP;
        let count_pad = count_width.saturating_sub(count.width());
        let mut spans = vec![
            Span::raw(" ".repeat(INDENT)),
            Span::styled(
                format!("{}{}", row.label, " ".repeat(label_pad)),
                Style::default().fg(muted),
            ),
            Span::styled(
                format!("{}{count}", " ".repeat(count_pad)),
                Style::default().fg(look.theme.core.text),
            ),
        ];
        if bar_width > 0 {
            spans.push(Span::raw(" ".repeat(GAP)));
            spans.push(bar(report, row, bar_width, look));
        }
        lines.push(Indented::plain(Line::from(spans)));
    }
    lines
}

/// The share of the window at which the report turns the warning colour.
const WARN_PERCENT: u64 = 80;
/// The share of the window at which the report turns the error colour.
const ERROR_PERCENT: u64 = 95;

/// The colour of the part of the window in use: the accent while there is
/// room, the warning colour from 80% and the error colour from 95%.
fn pressure(report: &ContextReport, look: &Look<'_>) -> Color {
    match report.percent() {
        Some(percent) if percent >= ERROR_PERCENT => look.theme.core.error,
        Some(percent) if percent >= WARN_PERCENT => look.theme.core.warning,
        _ => look.theme.core.accent,
    }
}

/// The line above the rows: what is in use, out of what, and how close that is.
fn header(report: &ContextReport, look: &Look<'_>) -> Line<'static> {
    let accent = Style::default().fg(look.theme.core.accent).add_modifier(Modifier::BOLD);
    let separator = look.symbols.separator;
    let used = compact(report.used());
    let mut spans = vec![Span::styled(
        i18n::notice(look.language, NoticeKey::ContextTitle),
        accent,
    )];
    let near = report.percent().is_some_and(|percent| percent >= WARN_PERCENT);
    let summary_body = match report.percent() {
        Some(percent) => i18n::notice(look.language, NoticeKey::ContextSummaryOf)
            .replace("{used}", &used)
            .replace("{window}", &compact(report.window))
            .replace("{percent}", &percent.to_string()),
        None => i18n::notice(look.language, NoticeKey::ContextSummaryInPlay).replace("{used}", &used),
    };
    let summary = format!(" {separator} {summary_body}");
    let summary_style = if near {
        Style::default().fg(pressure(report, look))
    } else {
        Style::default().fg(look.theme.core.muted)
    };
    spans.push(Span::styled(summary, summary_style));
    if near {
        spans.push(Span::styled(
            format!(
                " {separator} {}",
                i18n::notice(look.language, NoticeKey::ContextNearLimit)
            ),
            Style::default().fg(pressure(report, look)).add_modifier(Modifier::BOLD),
        ));
    }
    Line::from(spans)
}

/// The proportional bar of one row, scaled to the whole window.
///
/// A section that costs anything always shows one cell, so a small part of a
/// large window is still visible; the free row shows the cells nobody claimed.
fn bar(report: &ContextReport, row: &Row, width: usize, look: &Look<'_>) -> Span<'static> {
    let window = report.window.max(1);
    let cells = |tokens: u64| -> usize {
        if tokens == 0 {
            return 0;
        }
        let scaled = (tokens.saturating_mul(width as u64) / window) as usize;
        scaled.clamp(1, width)
    };
    let (glyph, count, style) = if row.free {
        (
            look.symbols.bar_empty,
            cells(row.tokens),
            Style::default().fg(look.theme.surface.dim),
        )
    } else {
        (
            look.symbols.bar_full,
            cells(row.tokens),
            Style::default().fg(pressure(report, look)),
        )
    };
    Span::styled(glyph.repeat(count), style)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{SymbolPreset, Theme};

    fn report(used_messages: u64, window: u64) -> ContextReport {
        ContextReport {
            system: 100,
            tools: 100,
            tool_count: 3,
            deferred_count: 0,
            messages: used_messages,
            message_count: 4,
            window,
        }
    }

    fn drawn(report: &ContextReport, preset: SymbolPreset) -> Vec<Line<'static>> {
        let theme = Theme::default();
        let look = Look {
            theme: &theme,
            symbols: preset.symbols(),
            width: 80,
            markdown: true,
            visual_blocks: true,
            charts: true,
            language: horon_agent_tool_types::Language::En,
            spin: "-",
        };
        lines(report, &look).iter().map(|row| row.line().clone()).collect()
    }

    fn text(line: &Line<'_>) -> String {
        line.spans.iter().map(|span| span.content.as_ref()).collect()
    }

    #[test]
    fn below_eighty_percent_the_header_is_quiet_and_the_bar_is_the_accent() {
        let theme = Theme::default();
        let rows = drawn(&report(300, 1000), SymbolPreset::Unicode);
        assert_eq!(text(&rows[0]), "context · ~500 of 1.0k tokens (50%)");
        assert_eq!(rows[0].spans[1].style.fg, Some(theme.core.muted));
        let bar = rows[1].spans.last().expect("a bar");
        assert_eq!(bar.style.fg, Some(theme.core.accent));
        assert!(bar.content.starts_with('█'), "{bar:?}");
    }

    #[test]
    fn from_eighty_percent_the_header_and_bars_turn_to_the_warning_colour() {
        let theme = Theme::default();
        let rows = drawn(&report(700, 1000), SymbolPreset::Unicode);
        assert_eq!(text(&rows[0]), "context · ~900 of 1.0k tokens (90%) · near the limit");
        assert_eq!(rows[0].spans[1].style.fg, Some(theme.core.warning));
        assert_eq!(rows[1].spans.last().expect("a bar").style.fg, Some(theme.core.warning));
    }

    #[test]
    fn from_ninety_five_percent_the_same_text_turns_to_the_error_colour() {
        let theme = Theme::default();
        let rows = drawn(&report(760, 1000), SymbolPreset::Unicode);
        assert!(text(&rows[0]).ends_with("(96%) · near the limit"), "{}", text(&rows[0]));
        assert_eq!(rows[0].spans[1].style.fg, Some(theme.core.error));
        assert_eq!(rows[0].spans[2].style.fg, Some(theme.core.error));
        assert_eq!(rows[1].spans.last().expect("a bar").style.fg, Some(theme.core.error));
    }

    #[test]
    fn the_ascii_preset_draws_the_bar_with_plain_characters() {
        let rows = drawn(&report(300, 1000), SymbolPreset::Ascii);
        let bar = rows[1].spans.last().expect("a bar");
        assert!(bar.content.chars().all(|c| c == '#'), "{bar:?}");
        let free = rows.last().expect("the free row").spans.last().expect("a bar");
        assert!(free.content.chars().all(|c| c == '-'), "{free:?}");
    }

    #[test]
    fn an_unknown_window_says_so_and_never_warns() {
        let rows = drawn(&report(900, 0), SymbolPreset::Unicode);
        assert_eq!(text(&rows[0]), "context · ~1.1k tokens in play");
    }

    #[test]
    fn korean_labels_align_count_and_bar_columns_by_display_width() {
        let theme = Theme::default();
        let look = Look {
            theme: &theme,
            symbols: SymbolPreset::Unicode.symbols(),
            width: 80,
            markdown: true,
            visual_blocks: true,
            charts: true,
            language: horon_agent_tool_types::Language::Ko,
            spin: "-",
        };
        let rows: Vec<Line<'static>> = lines(&report(300, 1000), &look)
            .iter()
            .map(|row| row.line().clone())
            .collect();
        assert_eq!(text(&rows[0]), "컨텍스트 · 전체 1.0k 토큰 중 ~500 (50%)");
        let bar_starts: Vec<usize> = rows[1..]
            .iter()
            .map(|row| {
                row.spans[..row.spans.len() - 1]
                    .iter()
                    .map(|span| span.content.as_ref().width())
                    .sum()
            })
            .collect();
        assert!(
            bar_starts.windows(2).all(|pair| pair[0] == pair[1]),
            "bar columns should match across Korean rows: {bar_starts:?}"
        );
    }
}

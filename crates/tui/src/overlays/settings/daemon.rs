//! The read-only daemon tab's rows and footer.
//!
//! The tab draws values the client received and cannot set, so its rendering is
//! kept apart from the editable rows and their widgets. The overlay still owns
//! the state; this module only reads the report and paints it.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::SettingsOverlay;
use crate::i18n::{self, UiKey};
use crate::look;
use crate::settings::DaemonSettings;
use crate::theme::{Symbols, Theme};
use crate::wrap;

/// Width of the label column on the daemon tab.
///
/// The separator after it is printed whatever the label's length: a label
/// wider than the column must not run into the value, or a row would read as
/// one word ("Stream idle timeout (seconds)240").
const DAEMON_LABEL_WIDTH: usize = 28;

/// The daemon tab's rows, in the order the server reported them.
///
/// A row prints the label the server sent, its value, and where the value came
/// from. None of the three is computed here: the client draws what it was told,
/// which is what keeps this tab honest about values it cannot set.
pub(super) fn daemon_lines(
    overlay: &SettingsOverlay,
    theme: &Theme,
    symbols: &Symbols,
    width: u16,
) -> Vec<Line<'static>> {
    let lang = overlay.language();
    if overlay.daemon().rows().is_empty() {
        // Every state without rows says which one it is: "not read yet",
        // "this daemon cannot say", and "it said nothing" read differently,
        // and a blank table would look like the third when it may be the first.
        return vec![Line::from(Span::styled(
            format!(" {}", overlay.daemon().notice_in(lang)),
            Style::default().fg(theme.core.muted),
        ))];
    }
    overlay
        .daemon()
        .rows()
        .iter()
        .enumerate()
        .map(|(position, row)| {
            let chosen = position == overlay.daemon_row;
            let selected = theme.selected();
            let base = if chosen {
                selected.fg(theme.core.text).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.core.text)
            };
            let origin = if chosen {
                selected.fg(theme.core.text).add_modifier(Modifier::ITALIC)
            } else {
                Style::default().fg(theme.core.muted)
            };
            let mut spans = if chosen {
                vec![
                    Span::styled(symbols.rail, selected.fg(theme.core.accent)),
                    Span::styled(" ", base),
                ]
            } else {
                vec![Span::raw(
                    " ".repeat(unicode_width::UnicodeWidthStr::width(symbols.rail) + 1),
                )]
            };
            spans.push(Span::styled(
                format!("{:<width$} ", row.label, width = DAEMON_LABEL_WIDTH),
                base,
            ));
            spans.push(Span::styled(row.value.clone(), base.fg(theme.core.accent)));
            spans.push(Span::styled(format!("  {}", row.source_label_in(lang)), origin));
            let mut spans = look::truncate_spans(spans, usize::from(width), symbols.ellipsis);
            if chosen {
                let pad = usize::from(width).saturating_sub(look::spans_width(&spans));
                spans.push(Span::styled(wrap::padding(pad).content, base));
            }
            Line::from(spans)
        })
        .collect()
}

/// The daemon tab's footer description text.
pub(super) fn daemon_footer_text(overlay: &SettingsOverlay) -> String {
    let lang = overlay.language();
    match overlay.daemon() {
        DaemonSettings::Unavailable(reason) | DaemonSettings::Failed(reason) => reason.clone(),
        DaemonSettings::Unknown | DaemonSettings::Loaded(_) => overlay
            .selected_daemon()
            .map(|row| i18n::ui(lang, UiKey::SettingsDaemonReadOnly).replace("{key}", &row.key))
            .unwrap_or_else(|| overlay.daemon().notice_in(lang).to_string()),
    }
}

/// The daemon tab's footer: what the row is, and the two keys it answers to.
pub(super) fn draw_daemon_footer(
    frame: &mut Frame<'_>,
    area: Rect,
    overlay: &SettingsOverlay,
    theme: &Theme,
    symbols: &Symbols,
) {
    let description = daemon_footer_text(overlay);
    let description = look::truncate_text(
        &description,
        usize::from(area.width.saturating_sub(1)),
        symbols.ellipsis,
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw(" "),
            Span::styled(description, Style::default().fg(theme.core.text)),
        ])),
        area,
    );
}

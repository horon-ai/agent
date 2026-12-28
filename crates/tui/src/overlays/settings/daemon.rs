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
use unicode_width::UnicodeWidthStr;

use super::SettingsOverlay;
use crate::i18n::{self, UiKey};
use crate::look;
use crate::settings::DaemonSettings;
use crate::theme::{Symbols, Theme};
use crate::wrap;

/// The least and the most columns the label column of the daemon tab takes; it
/// follows the longest name between them.
///
/// The separator after it is printed whatever the label's length: a label
/// wider than the column must not run into the value, or a row would read as
/// one word ("Stream idle timeout (seconds)240").
const DAEMON_LABEL_WIDTH: std::ops::RangeInclusive<usize> = 28..=36;

/// The daemon tab's rows, in the order the server reported them.
///
/// A row prints the setting's name in the client's language, its value, and where
/// the value came from. Value and source are drawn as the server sent them,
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
        return wrap::wrap_line(
            &Line::from(Span::styled(
                format!(" {}", overlay.daemon().notice_in(lang)),
                Style::default().fg(theme.core.muted),
            )),
            usize::from(width).max(1),
        );
    }
    let rail_width = UnicodeWidthStr::width(symbols.rail) + 1;
    let avail = usize::from(width).saturating_sub(rail_width);
    let rows = overlay.daemon().rows();
    let names: Vec<String> = rows
        .iter()
        .map(|row| look::sanitize_inline(&i18n::daemon_catalog::label(lang, &row.key, &row.label)).into_owned())
        .collect();
    let (least, most) = DAEMON_LABEL_WIDTH.into_inner();
    let longest = names.iter().map(|name| wrap::drawn_width(name)).max().unwrap_or(0);
    let label_col = longest.clamp(least, most).min(avail.saturating_sub(12).max(avail / 2));
    rows.iter()
        .zip(names)
        .enumerate()
        .map(|(position, (row, clean_label))| {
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
                vec![Span::raw(" ".repeat(rail_width))]
            };
            let clean_value = look::sanitize_inline(&row.value);
            let label_cells = wrap::drawn_width(&clean_label);
            let value_cells = wrap::drawn_width(clean_value.as_ref());
            let shown_label = if avail >= 10 && label_cells + 1 + value_cells > avail {
                let value_reserve = value_cells.min((avail / 3).max(4)).min(avail.saturating_sub(5));
                let max_label = avail.saturating_sub(value_reserve + 1).max(3);
                look::truncate_text(&clean_label, max_label, symbols.ellipsis).into_owned()
            } else {
                clean_label
            };
            let shown_cells = wrap::drawn_width(&shown_label);
            let target_col = label_col.min(avail.saturating_sub(value_cells + 1));
            let pad_cells = target_col.saturating_sub(shown_cells) + 1;
            spans.push(Span::styled(shown_label, base));
            spans.push(Span::styled(wrap::padding(pad_cells).content, base));
            spans.push(Span::styled(clean_value.into_owned(), base.fg(theme.core.accent)));
            if rail_width + shown_cells + pad_cells + value_cells + 3 <= usize::from(width) {
                let source = row.source_label_in(lang);
                let clean_source = look::sanitize_inline(&source);
                spans.push(Span::styled(format!("  {clean_source}"), origin));
            }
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
        DaemonSettings::Unavailable(reason) | DaemonSettings::Failed(reason) => {
            i18n::session_format::localize_daemon_reason(lang, reason).into_owned()
        }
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

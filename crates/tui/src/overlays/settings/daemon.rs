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
use crate::settings::DaemonSettings;
use crate::theme::Theme;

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
pub(super) fn daemon_lines(overlay: &SettingsOverlay, theme: &Theme) -> Vec<Line<'static>> {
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
            let base = if chosen {
                Style::default()
                    .fg(theme.core.text)
                    .bg(theme.prompt.selected_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.core.text)
            };
            let origin = if chosen {
                Style::default()
                    .fg(theme.core.text)
                    .bg(theme.prompt.selected_bg)
                    .add_modifier(Modifier::ITALIC)
            } else {
                Style::default().fg(theme.core.muted)
            };
            Line::from(vec![
                Span::styled(format!("  {:<width$} ", row.label, width = DAEMON_LABEL_WIDTH), base),
                Span::styled(row.value.clone(), base),
                Span::styled(format!("  {}", row.source_label_in(lang)), origin),
            ])
        })
        .collect()
}

/// The daemon tab's footer: what the row is, and the two keys it answers to.
pub(super) fn draw_daemon_footer(frame: &mut Frame<'_>, area: Rect, overlay: &SettingsOverlay, theme: &Theme) {
    let lang = overlay.language();
    let description = match overlay.daemon() {
        DaemonSettings::Unavailable(reason) | DaemonSettings::Failed(reason) => reason.clone(),
        DaemonSettings::Unknown | DaemonSettings::Loaded(_) => overlay
            .selected_daemon()
            .map(|row| i18n::ui(lang, UiKey::SettingsDaemonReadOnly).replace("{key}", &row.key))
            .unwrap_or_else(|| overlay.daemon().notice_in(lang).to_string()),
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(
                format!(" {description}"),
                Style::default().fg(theme.core.text),
            )),
            Line::from(Span::styled(
                i18n::ui(lang, UiKey::SettingsDaemonFooterKeys),
                Style::default().fg(theme.core.muted),
            )),
        ]),
        area,
    );
}

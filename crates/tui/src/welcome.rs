//! The start screen: what the pane shows before the first message.
//!
//! A mark with the product name and version, the one sentence that says what to
//! do, and up to three keys worth knowing. A pane at least [`CENTER_FROM`]
//! columns wide centres its rows; a narrower one keeps them against the left
//! edge, since a few centred words on a narrow pane read as a ragged column.
//! Below [`TITLE_FROM`] columns only the sentence is drawn, and no pane is ever
//! asked for more rows than it has: the optional rows give way before the
//! sentence does.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::App;
use crate::i18n::{self, ScreenKey, UiKey};
use crate::keys;
use crate::look;
use crate::wrap;

/// Panes this wide or wider centre the start screen.
const CENTER_FROM: usize = 60;

/// Panes narrower than this draw only the sentence.
const TITLE_FROM: usize = 40;

/// The rows of the start screen for a pane `width` columns wide and `height`
/// rows tall.
pub(super) fn rows(app: &App, width: u16, height: usize) -> Vec<Line<'static>> {
    let width = usize::from(width).max(1);
    let centered = width >= CENTER_FROM;
    let theme = &app.theme;
    let text = Style::default().fg(theme.core.text);

    let hint = wrap::wrap_line(
        &Line::from(Span::styled(i18n::ui(app.language, UiKey::EmptyTranscriptHint), text)),
        width,
    );
    let mut rows: Vec<Line<'static>> = Vec::new();
    if width >= TITLE_FROM {
        rows.push(title(app));
        rows.push(Line::default());
    }
    let title_rows = rows.len();
    rows.extend(hint);
    let hint_end = rows.len();
    if width >= TITLE_FROM
        && let Some(chips) = chips(app, width)
    {
        rows.push(Line::default());
        rows.push(chips);
    }

    // The optional rows go first when the pane is short: the key chips, then
    // the title, then whatever of the sentence does not fit.
    if rows.len() > height {
        rows.truncate(hint_end);
    }
    if rows.len() > height {
        rows.drain(..title_rows);
    }
    rows.truncate(height);

    if centered {
        rows = rows.into_iter().map(|row| centre(row, width)).collect();
    }
    rows
}

/// `◆ horon v1.2.3`: the mark, the name and the version.
fn title(app: &App) -> Line<'static> {
    let theme = &app.theme;
    let version = horon_agent_build_meta::runtime_release_semver().unwrap_or(horon_agent_build_meta::SEMVER);
    Line::from(vec![
        Span::styled(app.symbols.brand, Style::default().fg(theme.core.accent)),
        Span::styled(
            " horon",
            Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" v{}", version.trim_start_matches('v')),
            Style::default().fg(theme.core.muted),
        ),
    ])
}

/// The key chips for the start screen, as many as fit `width`; `None` when
/// not even one does.
///
/// A key the reader has unbound has no chip: naming a key that does nothing
/// is worse than naming fewer.
fn chips(app: &App, width: usize) -> Option<Line<'static>> {
    let language = app.language;
    let effort = app
        .bindings
        .first_key(keys::ids::APP_CYCLE_EFFORT)
        .map(|key| key.to_string());
    let mut chips: Vec<(String, &'static str)> = vec![
        ("/".to_string(), i18n::screen(language, ScreenKey::TipCommands)),
        ("@".to_string(), i18n::screen(language, ScreenKey::TipMention)),
    ];
    if let Some(key) = effort {
        chips.push((key, i18n::screen(language, ScreenKey::TipEffort)));
    }
    while !chips.is_empty() {
        let pairs: Vec<(&str, &str)> = chips.iter().map(|(key, label)| (key.as_str(), *label)).collect();
        let spans = look::key_chips(&pairs, &app.theme);
        if look::spans_width(&spans) <= width {
            return Some(Line::from(spans));
        }
        chips.pop();
    }
    None
}

/// `row` pushed right by half of the columns it leaves free.
fn centre(row: Line<'static>, width: usize) -> Line<'static> {
    let used = look::spans_width(&row.spans);
    let pad = width.saturating_sub(used) / 2;
    if pad == 0 {
        return row;
    }
    let mut spans = Vec::with_capacity(row.spans.len() + 1);
    spans.push(wrap::padding(pad));
    spans.extend(row.spans);
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let (_sender, receiver) = std::sync::mpsc::channel();
        App::new("test socket".to_string(), receiver)
    }

    fn text(rows: &[Line<'_>]) -> Vec<String> {
        rows.iter()
            .map(|row| row.spans.iter().map(|span| span.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn the_start_hint_survives_every_width() {
        let app = app();
        for width in [30u16, 80, 160] {
            let joined = text(&rows(&app, width, 24)).join(" ");
            assert!(
                joined.contains("Send a message to start"),
                "width {width} lost the start hint: {joined:?}"
            );
        }
    }

    #[test]
    fn a_wide_pane_centres_the_name_and_a_narrow_one_keeps_it_left() {
        let app = app();
        let wide = text(&rows(&app, 100, 24));
        let wide_title = wide.first().cloned().unwrap_or_default();
        assert!(
            wide_title.starts_with(' ') && wide_title.contains("◆ horon v"),
            "{wide_title:?}"
        );

        let narrow = text(&rows(&app, 50, 24));
        let narrow_title = narrow.first().cloned().unwrap_or_default();
        assert!(narrow_title.starts_with("◆ horon v"), "{narrow_title:?}");
    }

    #[test]
    fn the_key_chips_name_the_slash_the_at_sign_and_the_effort_key() {
        let app = app();
        let all = text(&rows(&app, 100, 24)).join("\n");
        assert!(all.contains("/ commands"), "{all}");
        assert!(all.contains("@ mention a file"), "{all}");
        assert!(all.contains("reasoning effort"), "{all}");
    }

    #[test]
    fn under_forty_columns_only_the_hint_is_drawn() {
        let app = app();
        let all = text(&rows(&app, 30, 24)).join("\n");
        assert!(!all.contains("horon v"), "{all}");
        assert!(!all.contains("@ mention") && !all.contains("reasoning effort"), "{all}");
        assert!(all.contains("Send a message to start"), "{all}");
    }

    #[test]
    fn a_short_pane_is_never_asked_for_more_rows_than_it_has() {
        let app = app();
        for height in 1..=8 {
            let rows = rows(&app, 80, height);
            assert!(rows.len() <= height, "height {height} got {} rows", rows.len());
            assert!(
                text(&rows).join(" ").contains("Send a message to start"),
                "height {height} lost the hint"
            );
        }
    }

    #[test]
    fn no_row_is_wider_than_the_pane() {
        let app = app();
        for width in [20u16, 39, 40, 59, 60, 61, 120] {
            for row in rows(&app, width, 24) {
                assert!(
                    look::spans_width(&row.spans) <= usize::from(width),
                    "width {width}: {:?}",
                    text(std::slice::from_ref(&row))
                );
            }
        }
    }
}

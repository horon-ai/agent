//! The pieces drawn around the conversation: the scrollbar in its rightmost
//! column, the messages waiting for the running turn above the status line,
//! and the rows of the draft.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::{App, Message};
use crate::theme::Theme;

/// Wrap before reserving rows so even a long approval action is fully visible.
pub(crate) fn prompt_rows(app: &App, width: u16) -> Vec<Line<'static>> {
    let theme = &app.theme;
    app.prompt_lines()
        .into_iter()
        .enumerate()
        .flat_map(|(index, text)| {
            // The first line is the prompt itself; a background sets it apart
            // from the rest of the pane.
            let style = if index == 0 {
                Style::default()
                    .fg(theme.prompt.prompt_border)
                    .bg(theme.prompt.selected_bg)
            } else {
                Style::default().fg(theme.prompt.prompt_text)
            };
            crate::wrap::wrap_line(&Line::from(text), usize::from(width))
                .into_iter()
                .map(move |row| row.style(style))
        })
        .collect()
}

/// The most queued messages drawn; the rest are counted on the last row.
const MAX_QUEUE_ROWS: usize = 3;

/// Rows the queued messages take: one per message up to the cap, and none
/// without a queue.
pub(crate) fn queue_rows(queued: usize) -> u16 {
    u16::try_from(queued.min(MAX_QUEUE_ROWS)).unwrap_or(0)
}

/// What the draft's rows are drawn with.
pub(crate) struct DraftLook<'a> {
    /// The prompt marker and the gap after it, drawn on the first row.
    pub marker: &'a str,
    /// The cells the marker and its gap take; every other row is padded to it.
    pub lead: u16,
    /// The cells a row has for its text after the lead.
    pub text_width: u16,
    /// The draft's blocks, drawn before the text of its first line.
    pub chips: &'a [Span<'static>],
    /// The cells the blocks take.
    pub first_lead: u16,
    /// The suggested rest of the draft, drawn after the caret.
    pub ghost: Option<&'a str>,
}

/// Format the prompt marker and trailing space without allocating on known presets.
pub(crate) fn prompt_marker(marker: &'static str) -> std::borrow::Cow<'static, str> {
    match marker {
        "❯" => std::borrow::Cow::Borrowed("❯ "),
        ">" => std::borrow::Cow::Borrowed("> "),
        other => std::borrow::Cow::Owned(format!("{other} ")),
    }
}

/// Static spaces for indenting continuation draft rows without allocating.
const LEAD_SPACES: &str = "                                ";

/// One row per visible line of the draft.
///
/// Only the first row carries the prompt marker, and only the draft's first
/// line carries the blocks, as spans ahead of its text: every other row is
/// padded past the marker, so the text lines up under itself and not under the
/// blocks.
pub(crate) fn draft_lines<'a>(view: &'a crate::input::View, look: &DraftLook<'a>, theme: &Theme) -> Vec<Line<'a>> {
    let lead_len = usize::from(look.lead);
    let mut long_padding: Option<String> = None;
    view.rows
        .iter()
        .enumerate()
        .map(|(row, text)| {
            let blocks = view.first_line + row == 0;
            let cap = 2 + if blocks { look.chips.len() } else { 0 } + usize::from(look.ghost.is_some());
            let mut spans = Vec::with_capacity(cap);
            if row == 0 {
                spans.push(Span::styled(look.marker, Style::default().fg(theme.core.accent)));
            } else if lead_len <= LEAD_SPACES.len() {
                spans.push(Span::raw(&LEAD_SPACES[..lead_len]));
            } else {
                let pad = long_padding.get_or_insert_with(|| " ".repeat(lead_len));
                spans.push(Span::raw(pad.clone()));
            }
            if blocks {
                spans.extend(look.chips.iter().cloned());
            }
            spans.push(Span::styled(
                text.as_str(),
                Style::default().fg(theme.prompt.prompt_text),
            ));
            if row == view.cursor_row
                && let Some(ghost) = look.ghost
            {
                let width = if blocks {
                    look.text_width.saturating_sub(look.first_lead)
                } else {
                    look.text_width
                };
                let room = width.saturating_sub(crate::input::text_cells(text));
                let tail = crate::input::clip_cells_str(ghost, room);
                if !tail.is_empty() {
                    spans.push(Span::styled(tail, Style::default().fg(theme.core.muted)));
                }
            }
            Line::from(spans)
        })
        .collect()
}

/// One row per waiting message, oldest first, the last row naming how many
/// more wait behind the ones shown.
#[cfg(test)]
pub(crate) fn queue_lines(queue: &[Message], rows: usize, theme: &Theme) -> Vec<Line<'static>> {
    queue_lines_in(queue, rows, theme, horon_agent_tool_types::Language::En)
}

/// Localized queue lines above the status line.
pub(crate) fn queue_lines_in(
    queue: &[Message],
    rows: usize,
    theme: &Theme,
    lang: horon_agent_tool_types::Language,
) -> Vec<Line<'static>> {
    let shown = if queue.len() > rows {
        rows.saturating_sub(1)
    } else {
        rows
    };
    let label = Style::default().fg(theme.transcript.notice);
    let text = Style::default()
        .fg(theme.transcript.user_text)
        .add_modifier(Modifier::DIM);
    let prefix = format!("⏳ {}  ", crate::i18n::ui(lang, crate::i18n::UiKey::QueueLabel));
    let mut lines: Vec<Line<'static>> = queue
        .iter()
        .take(shown)
        .map(|message| {
            let mut iter = message.display.lines();
            let first = iter.next().unwrap_or("");
            let body = if iter.next().is_some() {
                format!("{first} …")
            } else {
                first.to_owned()
            };
            Line::from(vec![Span::styled(prefix.clone(), label), Span::styled(body, text)])
        })
        .collect();
    if queue.len() > shown && rows > 0 {
        let more =
            crate::i18n::ui(lang, crate::i18n::UiKey::QueueMore).replace("{n}", &(queue.len() - shown).to_string());
        lines.push(Line::from(Span::styled(format!("⏳ {more}"), label)));
    }
    lines
}

/// The `(start, len)` row range of a scrollbar thumb `rows` tall.
///
/// `total` rows of conversation are seen through `rows` of them, `offset` rows
/// above the end. Nothing is drawn when everything fits.
pub(crate) fn scrollbar_thumb(total: usize, rows: usize, offset: usize) -> Option<(usize, usize)> {
    if rows == 0 || total <= rows {
        return None;
    }
    let thumb = (rows * rows / total).clamp(1, rows);
    let travel = rows - thumb;
    let hidden = total - rows;
    let from_top = hidden - offset.min(hidden);
    let start = from_top * travel / hidden;
    Some((start, thumb))
}

/// Draw the scrollbar in the rightmost column of `area`, over its first `rows`.
///
/// The height comes from the last measurement of the conversation; a view that
/// follows the end and was never measured has nothing to place a thumb by, so
/// it is left without one rather than given a guess.
pub(crate) fn draw_scrollbar(buffer: &mut Buffer, area: Rect, rows: u16, app: &App) {
    let Some(total) = app.scroll.total_height() else {
        return;
    };
    let rows_usize = usize::from(rows);
    let Some((start, thumb)) = scrollbar_thumb(total, rows_usize, app.scroll.offset()) else {
        return;
    };
    let end = start + thumb;
    let x = area.right().saturating_sub(1);
    for row in 0..rows_usize {
        let (symbol, color) = if row >= start && row < end {
            ("┃", app.theme.core.muted)
        } else {
            ("│", app.theme.core.border)
        };
        let y = area.y.saturating_add(u16::try_from(row).unwrap_or(u16::MAX));
        buffer[(x, y)].set_symbol(symbol).set_fg(color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thumb_follows_the_view_and_hides_when_everything_fits() {
        assert_eq!(scrollbar_thumb(5, 10, 0), None);
        // At the end the thumb sits at the bottom; at the top, at the top.
        assert_eq!(scrollbar_thumb(40, 10, 0), Some((8, 2)));
        assert_eq!(scrollbar_thumb(40, 10, 30), Some((0, 2)));
        // A huge conversation still gets a thumb of one row.
        assert_eq!(scrollbar_thumb(10_000, 10, 0), Some((9, 1)));
    }

    #[test]
    fn the_queue_shows_its_oldest_messages_and_counts_the_rest() {
        let theme = Theme::default();
        let queue: Vec<Message> = ["first", "second\nline", "third", "fourth"]
            .iter()
            .map(|text| Message {
                text: (*text).to_string(),
                display: (*text).to_string(),
            })
            .collect();
        let rows = usize::from(queue_rows(queue.len()));
        let text: Vec<String> = queue_lines(&queue, rows, &theme)
            .iter()
            .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect())
            .collect();
        assert_eq!(text, ["⏳ queued  first", "⏳ queued  second …", "⏳ +2 more queued"]);
        assert_eq!(queue_rows(0), 0);
    }
}

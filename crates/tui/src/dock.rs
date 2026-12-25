//! The pieces drawn around the conversation: the scrollbar in its rightmost
//! column, the messages waiting for the running turn above the status line,
//! and the rows of the draft. The boxed dock itself and the cards of a pending
//! decision are drawn by the submodules.

mod cards;
pub(crate) mod frame;

use std::ops::Range;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::{App, Message};
use crate::commands::Registry;
use crate::input::{Input, View};
use crate::theme::{Symbols, Theme};

/// The rows of the prompt on screen, wrapped to `width` before the frame
/// reserves them, so even a long approval action is fully visible.
pub(crate) fn prompt_rows(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    cards::rows(app, width, height)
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
    /// The numbers of the draft's attachments, which their chips are drawn
    /// with where each sits.
    pub numbers: &'a crate::anchor::Numbers,
    /// The glyph preset and theme the chips are drawn in.
    pub symbols: &'a Symbols,
    pub theme: &'a Theme,
    /// The suggested rest of the draft, drawn after the caret.
    pub ghost: Option<&'a str>,
    /// The draft's skill blocks: the character ranges of the listed skill
    /// addresses on the lines shown, counted from the start of the draft.
    pub skills: &'a [Range<usize>],
    /// What a skill block draws in place of its address's `/`: one cell, like
    /// the character it stands for.
    pub skill_mark: &'static str,
}

/// The skill blocks of the draft lines a frame shows, kept while the draft,
/// the skill list and the lines shown stay the same, so a frame that draws
/// the same draft again reads none of its characters.
#[derive(Debug, Default)]
pub(crate) struct SkillBlocks {
    /// The draft revision, skill-list generation, first line and line count
    /// the ranges were read for.
    key: Option<(u64, u64, usize, usize)>,
    /// The character ranges of the listed skill addresses on those lines.
    ranges: Vec<Range<usize>>,
}

impl SkillBlocks {
    /// Bring the ranges in line with the lines `view` shows of `input`.
    pub(crate) fn refresh(&mut self, input: &Input, commands: &Registry, view: &View) {
        let key = (
            input.revision(),
            commands.generation(),
            view.first_line,
            view.rows.len(),
        );
        if self.key == Some(key) {
            return;
        }
        self.key = Some(key);
        self.ranges.clear();
        if !crate::app::skills_apply(input, commands) {
            return;
        }
        for line in view.first_line..view.first_line + view.rows.len() {
            let (start, chars) = input.line_chars(line);
            let found = commands.skill_addresses(chars, true);
            self.ranges
                .extend(found.into_iter().map(|range| start + range.start..start + range.end));
        }
    }

    /// The ranges the last [`Self::refresh`] read.
    pub(crate) fn ranges(&self) -> &[Range<usize>] {
        &self.ranges
    }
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
/// Only the first row carries the prompt marker: every other row is padded
/// past it, so the text lines up under itself. An attachment chip and a skill
/// block are drawn where each sits in the text.
pub(crate) fn draft_lines<'a>(view: &'a crate::input::View, look: &DraftLook<'a>, theme: &Theme) -> Vec<Line<'a>> {
    let lead_len = usize::from(look.lead);
    let mut long_padding: Option<String> = None;
    view.rows
        .iter()
        .enumerate()
        .map(|(row, text)| {
            let cap = 2 + usize::from(look.ghost.is_some());
            let mut spans = Vec::with_capacity(cap);
            if row == 0 {
                spans.push(Span::styled(look.marker, Style::default().fg(theme.core.accent)));
            } else if lead_len <= LEAD_SPACES.len() {
                spans.push(Span::raw(&LEAD_SPACES[..lead_len]));
            } else {
                let pad = long_padding.get_or_insert_with(|| " ".repeat(lead_len));
                spans.push(Span::raw(pad.clone()));
            }
            let plain = Style::default().fg(theme.prompt.prompt_text);
            let block = Style::default()
                .fg(theme.transcript.tool_title)
                .add_modifier(Modifier::BOLD);
            let start = view.row_starts.get(row).copied().unwrap_or(0);
            push_row_text(&mut spans, text, start, look, plain, block);
            if row == view.cursor_row
                && let Some(ghost) = look.ghost
            {
                let room = look
                    .text_width
                    .saturating_sub(look.numbers.text_cells_in(text, look.symbols));
                let tail = crate::input::clip_cells_str(ghost, room);
                if !tail.is_empty() {
                    spans.push(Span::styled(tail, Style::default().fg(theme.core.muted)));
                }
            }
            Line::from(spans)
        })
        .collect()
}

/// The text of one draft row, with every skill block on it drawn as a block
/// and every attachment as its chip.
///
/// A block keeps the cells of the address it stands for, so the caret, a click
/// and the wrap of the row read the same cells the text takes: the address is
/// drawn in the skill colour, its `/` as `✦`. A block cut by the row's left
/// edge keeps the characters that are in view. A chip takes the cells the
/// editor measured it as, so the same holds for it.
fn push_row_text<'a>(
    spans: &mut Vec<Span<'a>>,
    text: &'a str,
    start: usize,
    look: &DraftLook<'_>,
    plain: Style,
    block: Style,
) {
    let skills = look.skills;
    let length = text.chars().count();
    let end = start + length;
    let mut shown = skills
        .iter()
        .filter(|range| range.start < end && range.end > start)
        .peekable();
    if shown.peek().is_none() {
        push_with_chips(spans, text, plain, look);
        return;
    }
    let byte = |offset: usize| text.char_indices().nth(offset).map_or(text.len(), |(at, _)| at);
    let mut done = 0;
    for range in shown {
        let from = range.start.max(start) - start;
        let to = range.end.min(end) - start;
        if from > done {
            push_with_chips(spans, &text[byte(done)..byte(from)], plain, look);
        }
        let mut body = byte(from);
        if range.start >= start && text[body..].starts_with('/') {
            spans.push(Span::styled(look.skill_mark, block));
            body += '/'.len_utf8();
        }
        if byte(to) > body {
            spans.push(Span::styled(&text[body..byte(to)], block));
        }
        done = to;
    }
    if done < length {
        push_with_chips(spans, &text[byte(done)..], plain, look);
    }
}

/// `text` in `style`, with each attachment anchor in it drawn as its chip:
/// the preset's image or file icon and `#N`, in the attachment's colour.
fn push_with_chips<'a>(spans: &mut Vec<Span<'a>>, text: &'a str, style: Style, look: &DraftLook<'_>) {
    let numbers = look.numbers;
    let mut rest = text;
    while let Some((at, anchor)) = rest
        .char_indices()
        .find(|(_, character)| numbers.number(*character).is_some())
    {
        if at > 0 {
            spans.push(Span::styled(&rest[..at], style));
        }
        if let Some((kind, number)) = numbers.number(anchor) {
            let chip = Style::default()
                .fg(crate::anchor::color_in(kind, number, look.theme))
                .add_modifier(Modifier::BOLD);
            spans.push(Span::styled(crate::anchor::label_in(kind, number, look.symbols), chip));
        }
        rest = &rest[at + anchor.len_utf8()..];
    }
    // An empty row still draws one empty span.
    if !rest.is_empty() || text.is_empty() {
        spans.push(Span::styled(rest, style));
    }
}

/// What the queue rows are drawn with.
pub(crate) struct QueueLook<'a> {
    pub theme: &'a Theme,
    pub symbols: &'a Symbols,
    pub lang: horon_agent_tool_types::Language,
    /// Columns a row may take.
    pub width: usize,
}

/// Localized queue lines above the dock.
///
/// A steered message is already with the daemon and waits for the turn to
/// read it; a follow-up waits here for the turn to end. The two are labelled
/// apart, as oh-my-pi groups its steering and follow-up queues. A row is the
/// tree's last-branch glyph, the label in `muted` and the message in `text`.
pub(crate) fn queue_lines_in(
    steering: &[&Message],
    queue: &[Message],
    rows: usize,
    look: &QueueLook<'_>,
) -> Vec<Line<'static>> {
    let QueueLook {
        theme,
        symbols,
        lang,
        width,
    } = *look;
    let total = steering.len() + queue.len();
    let shown = if total > rows { rows.saturating_sub(1) } else { rows };
    let muted = Style::default().fg(theme.core.muted);
    let text = Style::default().fg(theme.core.text);
    let steer_prefix = format!(
        "{} {}  ",
        symbols.tree_last,
        crate::i18n::ui(lang, crate::i18n::UiKey::QueueSteerLabel)
    );
    let queue_prefix = format!(
        "{} {}  ",
        symbols.tree_last,
        crate::i18n::ui(lang, crate::i18n::UiKey::QueueLabel)
    );
    let mut lines: Vec<Line<'static>> = steering
        .iter()
        .map(|message| (&steer_prefix, *message))
        .chain(queue.iter().map(|message| (&queue_prefix, message)))
        .take(shown)
        .map(|(prefix, message)| {
            let display = crate::anchor::markers(&message.display);
            let mut iter = display.lines();
            let first = iter.next().unwrap_or("");
            let body = if iter.next().is_some() {
                format!("{first} {}", symbols.ellipsis)
            } else {
                first.to_owned()
            };
            let mut spans = vec![Span::styled(prefix.clone(), muted)];
            spans.extend(crate::item_lines::chip_spans(&body, text, symbols, theme));
            Line::from(crate::look::truncate_spans(spans, width, symbols.ellipsis))
        })
        .collect();
    if total > shown && rows > 0 {
        let more = crate::i18n::ui(lang, crate::i18n::UiKey::QueueMore).replace("{n}", &(total - shown).to_string());
        lines.push(Line::from(Span::styled(format!("{} {more}", symbols.tree_last), muted)));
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
            (app.symbols.scroll_thumb, app.theme.core.muted)
        } else {
            (app.symbols.scroll_track, app.theme.surface.dim)
        };
        let y = area.y.saturating_add(u16::try_from(row).unwrap_or(u16::MAX));
        buffer[(x, y)].set_symbol(symbol).set_fg(color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::SymbolPreset;

    fn text(line: &Line<'_>) -> String {
        line.spans.iter().map(|span| span.content.as_ref()).collect()
    }

    fn message(text: &str) -> Message {
        Message::new(text.to_string(), None)
    }

    #[test]
    fn queue_rows_take_the_preset_s_branch_glyph_and_count_the_rest() {
        let theme = Theme::default();
        let symbols = SymbolPreset::Ascii.symbols();
        let look = QueueLook {
            theme: &theme,
            symbols: &symbols,
            lang: horon_agent_tool_types::Language::En,
            width: 40,
        };
        let steering = message("stop and use tests");
        let queue = [message("first\nsecond"), message("b"), message("c")];
        let lines = queue_lines_in(&[&steering], &queue, 3, &look);
        let rows: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(rows[0], "`- steering  stop and use tests");
        assert_eq!(rows[1], "`- queued  first ...");
        assert_eq!(rows[2], "`- +2 more queued");
    }

    #[test]
    fn a_queue_row_never_runs_past_the_pane() {
        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();
        let look = QueueLook {
            theme: &theme,
            symbols: &symbols,
            lang: horon_agent_tool_types::Language::En,
            width: 20,
        };
        let queue = [message("한글로 아주 긴 메시지를 적어서 줄이 넘치는지 봅니다")];
        let lines = queue_lines_in(&[], &queue, 1, &look);
        assert!(crate::look::spans_width(&lines[0].spans) <= 20);
        assert!(text(&lines[0]).ends_with('…'), "{:?}", text(&lines[0]));
    }

    #[test]
    fn the_scrollbar_thumb_stays_inside_the_track() {
        assert_eq!(scrollbar_thumb(100, 10, 0), Some((9, 1)));
        assert_eq!(scrollbar_thumb(5, 10, 0), None);
    }
}

//! The pieces drawn around the conversation: the scrollbar in its rightmost
//! column, the messages waiting for the running turn above the status line,
//! and the rows of the draft.

use std::ops::Range;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::{App, Message};
use crate::commands::Registry;
use crate::input::{Input, View};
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
    /// The numbers of the draft's attachments, which their chips are drawn
    /// with where each sits.
    pub numbers: &'a crate::anchor::Numbers,
    /// The suggested rest of the draft, drawn after the caret.
    pub ghost: Option<&'a str>,
    /// The draft's skill blocks: the character ranges of the listed skill
    /// addresses on the lines shown, counted from the start of the draft.
    pub skills: &'a [Range<usize>],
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
            let start = view.row_starts.get(row).copied().unwrap_or(0);
            push_row_text(&mut spans, text, start, look, plain);
            if row == view.cursor_row
                && let Some(ghost) = look.ghost
            {
                let room = look.text_width.saturating_sub(look.numbers.text_cells(text));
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
fn push_row_text<'a>(spans: &mut Vec<Span<'a>>, text: &'a str, start: usize, look: &DraftLook<'_>, plain: Style) {
    let skills = look.skills;
    let length = text.chars().count();
    let end = start + length;
    let mut shown = skills
        .iter()
        .filter(|range| range.start < end && range.end > start)
        .peekable();
    if shown.peek().is_none() {
        push_with_chips(spans, text, plain, look.numbers);
        return;
    }
    let block = Style::default()
        .fg(crate::attachments::SKILL_COLOR)
        .add_modifier(Modifier::BOLD);
    let byte = |offset: usize| text.char_indices().nth(offset).map_or(text.len(), |(at, _)| at);
    let mut done = 0;
    for range in shown {
        let from = range.start.max(start) - start;
        let to = range.end.min(end) - start;
        if from > done {
            push_with_chips(spans, &text[byte(done)..byte(from)], plain, look.numbers);
        }
        let mut body = byte(from);
        if range.start >= start && text[body..].starts_with('/') {
            spans.push(Span::styled(SKILL_MARK, block));
            body += '/'.len_utf8();
        }
        if byte(to) > body {
            spans.push(Span::styled(&text[body..byte(to)], block));
        }
        done = to;
    }
    if done < length {
        push_with_chips(spans, &text[byte(done)..], plain, look.numbers);
    }
}

/// `text` in `style`, with each attachment anchor in it drawn as its chip:
/// `📷 #N` or `📄 #N` in the attachment's colour, as omp draws it.
fn push_with_chips<'a>(spans: &mut Vec<Span<'a>>, text: &'a str, style: Style, numbers: &crate::anchor::Numbers) {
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
                .fg(crate::anchor::color(kind, number))
                .add_modifier(Modifier::BOLD);
            spans.push(Span::styled(crate::anchor::label(kind, number), chip));
        }
        rest = &rest[at + anchor.len_utf8()..];
    }
    // An empty row still draws one empty span.
    if !rest.is_empty() || text.is_empty() {
        spans.push(Span::styled(rest, style));
    }
}

/// What a skill block draws in place of its address's `/`: one cell, like the
/// character it stands for.
const SKILL_MARK: &str = "✦";

/// One row per waiting message, the messages steered into the running turn
/// first and the follow-ups after them, oldest first, the last row naming how
/// many more wait behind the ones shown.
#[cfg(test)]
pub(crate) fn queue_lines(steering: &[&Message], queue: &[Message], rows: usize, theme: &Theme) -> Vec<Line<'static>> {
    queue_lines_in(steering, queue, rows, theme, horon_agent_tool_types::Language::En)
}

/// Localized queue lines above the status line.
///
/// A steered message is already with the daemon and waits for the turn to
/// read it; a follow-up waits here for the turn to end. The two are labelled
/// apart, as oh-my-pi groups its steering and follow-up queues.
pub(crate) fn queue_lines_in(
    steering: &[&Message],
    queue: &[Message],
    rows: usize,
    theme: &Theme,
    lang: horon_agent_tool_types::Language,
) -> Vec<Line<'static>> {
    let total = steering.len() + queue.len();
    let shown = if total > rows { rows.saturating_sub(1) } else { rows };
    let label = Style::default().fg(theme.transcript.notice);
    let text = Style::default()
        .fg(theme.transcript.user_text)
        .add_modifier(Modifier::DIM);
    let steer_prefix = format!("↪ {}  ", crate::i18n::ui(lang, crate::i18n::UiKey::QueueSteerLabel));
    let queue_prefix = format!("⏳ {}  ", crate::i18n::ui(lang, crate::i18n::UiKey::QueueLabel));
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
                format!("{first} …")
            } else {
                first.to_owned()
            };
            let mut spans = vec![Span::styled(prefix.clone(), label)];
            spans.extend(crate::item_lines::chip_spans(&body, text));
            Line::from(spans)
        })
        .collect();
    if total > shown && rows > 0 {
        let more = crate::i18n::ui(lang, crate::i18n::UiKey::QueueMore).replace("{n}", &(total - shown).to_string());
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
        let text: Vec<String> = queue_lines(&[], &queue, rows, &theme)
            .iter()
            .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect())
            .collect();
        assert_eq!(text, ["⏳ queued  first", "⏳ queued  second …", "⏳ +2 more queued"]);
        assert_eq!(queue_rows(0), 0);
    }

    #[test]
    fn the_dock_draws_steering_before_follow_ups() {
        let theme = Theme::default();
        let message = |text: &str| Message {
            text: text.to_string(),
            display: text.to_string(),
        };
        let steered = message("read this now");
        let queue = vec![message("after the turn")];
        let rows = usize::from(queue_rows(2));
        let text: Vec<String> = queue_lines(&[&steered], &queue, rows, &theme)
            .iter()
            .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect())
            .collect();
        assert_eq!(text, ["↪ steering  read this now", "⏳ queued  after the turn"]);

        // The count covers both kinds once the dock is full.
        let more = vec![message("two"), message("three"), message("four")];
        let rows = usize::from(queue_rows(1 + more.len()));
        let text: Vec<String> = queue_lines(&[&steered], &more, rows, &theme)
            .iter()
            .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect())
            .collect();
        assert_eq!(
            text,
            ["↪ steering  read this now", "⏳ queued  two", "⏳ +2 more queued"]
        );
    }

    /// A registry listing `names` as skills.
    fn skills(names: &[&str]) -> Registry {
        let user = tempfile::tempdir().expect("a user command directory");
        let mut registry = Registry::new(user.path().to_path_buf());
        registry.set_skills(
            names
                .iter()
                .map(|name| crate::commands::Skill {
                    name: (*name).to_string(),
                    description: String::new(),
                })
                .collect(),
        );
        registry
    }

    /// The draft's rows as `(text, is block)` runs after the marker.
    fn drawn(input: &Input, registry: &Registry, width: u16) -> Vec<Vec<(String, bool)>> {
        let theme = Theme::default();
        let view = input.view(width, 4);
        let mut blocks = SkillBlocks::default();
        blocks.refresh(input, registry, &view);
        let look = DraftLook {
            marker: "❯ ",
            lead: 2,
            text_width: width,
            numbers: input.numbers(),
            ghost: None,
            skills: blocks.ranges(),
        };
        draft_lines(&view, &look, &theme)
            .iter()
            .map(|line| {
                line.spans[1..]
                    .iter()
                    .map(|span| {
                        let block = span.style.fg == Some(crate::attachments::SKILL_COLOR);
                        (span.content.to_string(), block)
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_skill_block_is_drawn_where_its_address_sits() {
        let registry = skills(&["demo", "demo-review"]);
        let mut input = Input::new();
        input.set_text("fix /skill:demo-review now\n/skill:demo /skill:nope");
        assert_eq!(
            drawn(&input, &registry, 60),
            [
                vec![
                    ("fix ".to_string(), false),
                    ("✦".to_string(), true),
                    ("skill:demo-review".to_string(), true),
                    (" now".to_string(), false),
                ],
                vec![
                    ("✦".to_string(), true),
                    ("skill:demo".to_string(), true),
                    (" /skill:nope".to_string(), false),
                ],
            ]
        );

        // A line scrolled under the caret keeps the part of a block in view,
        // without a mark in the middle of the address.
        input.set_text("/skill:demo-review tail");
        let rows = drawn(&input, &registry, 12);
        assert_eq!(rows[0][0], ("review".to_string(), true), "{rows:?}");
        assert!(rows[0].iter().all(|(text, _)| !text.contains('✦')), "{rows:?}");

        // Another command is sent as typed, so its words are not blocks.
        input.set_text("/model x /skill:demo");
        assert_eq!(
            drawn(&input, &registry, 60),
            [vec![("/model x /skill:demo".to_string(), false)]]
        );
    }
}

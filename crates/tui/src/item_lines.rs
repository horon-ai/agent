//! The lines one transcript item is made of, before they are wrapped.
//!
//! The pane draws the newest items first and stops when it fills, so an item's
//! lines are built only when they are about to be shown. Each line carries the
//! columns its continuation rows keep ([`Indented`]), because a wrapped item has
//! to stay under the text its prefix introduced rather than sliding back to the
//! first column.
//!
//! Assistant text is the one kind that is rendered as Markdown, and only while
//! `transcript.markdown` says so: a user's own words, a tool line and a notice
//! are shown the way they were produced.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::App;
use crate::i18n::{self, ScreenKey};
use crate::look;
use crate::markdown;
use crate::settings::Settings;
use crate::theme::{Symbols, Theme};
use crate::tool_expand;
use crate::tool_line;
use crate::transcript::{Item, TurnMetrics};
use crate::wrap::{self, Indented};

/// Columns a wrapped continuation row keeps under a prefixed item.
///
/// It is the width of a one-glyph prefix and its space, which is what `> ` and
/// a notice bullet both are, and it is also the pad a second logical line gets,
/// so both kinds of continuation line up on the same column.
pub(crate) const INDENT: usize = 2;

/// What one item's lines are drawn with, gathered once per block.
pub(crate) struct Look<'a> {
    pub(crate) theme: &'a Theme,
    pub(crate) symbols: Symbols,
    pub(crate) width: u16,
    pub(crate) markdown: bool,
    pub(crate) visual_blocks: bool,
    pub(crate) charts: bool,
    pub(crate) language: horon_agent_tool_types::Language,
    /// The glyph running work turns on in this frame (see `App::spin`).
    pub(crate) spin: &'static str,
}

impl<'a> Look<'a> {
    /// The look of a frame drawing `app` at `width`.
    pub(crate) fn new(app: &'a App, width: u16) -> Self {
        Self {
            theme: &app.theme,
            symbols: app.symbols,
            width,
            markdown: markdown_enabled(&app.settings),
            visual_blocks: visual_blocks_enabled(&app.settings),
            charts: charts_enabled(&app.settings),
            language: app.language,
            spin: app.spin(),
        }
    }
}

/// Whether assistant text is rendered as Markdown.
///
/// Read from the resolved settings rather than cached in the app: the settings
/// screen flips it while the transcript is on screen, so every frame that has to
/// agree with the measurement it just took reads it fresh.
pub(crate) fn markdown_enabled(settings: &Settings) -> bool {
    settings.boolean("transcript.markdown").unwrap_or(true)
}

/// Whether a supported visual block is drawn rather than left as source.
///
/// Read fresh for the same reason as `markdown_enabled`: the settings screen
/// flips it while the transcript is on screen, and the frame that draws a block
/// has to agree with the height the scrollback measured for it.
pub(crate) fn visual_blocks_enabled(settings: &Settings) -> bool {
    settings.boolean("transcript.visual_blocks").unwrap_or(true)
}

/// Whether charts under Markdown tables and in `chart` fences are drawn.
pub(crate) fn charts_enabled(settings: &Settings) -> bool {
    settings.boolean("transcript.charts").unwrap_or(true)
}

/// The lines of one item, in display order.
///
/// `expand` is consulted for tool items only: the pane passes the frame it built
/// for this draw, so a call whose output was cut is drawn in full without the
/// look having to carry state that belongs to the transcript.
pub(crate) fn lines(item: &Item, look: &Look<'_>, expand: Option<&tool_expand::Frame<'_>>) -> Vec<Indented> {
    match item {
        Item::User(text) => user_card(text, look),
        // A queued message is drawn above the input while it waits, so it does
        // not scroll away with the conversation; it joins the transcript as the
        // message it is when the turn before it ends.
        Item::Queued(_) => Vec::new(),
        Item::Assistant(text) => answer(text, look),
        Item::Tool(call) => {
            if hidden(call, expand) {
                return Vec::new();
            }
            let mut retained = match expand {
                Some(expand) => expand.retained(&call.call_id),
                None => tool_line::Retained::default(),
            };
            retained.language = look.language;
            tool_line::lines_with(call, look.theme, look.symbols, look.width, retained, look.spin)
        }
        Item::Notice(text) => notice(text, look),
        Item::Warning(text) => {
            let style = Style::default().fg(look.theme.core.warning);
            let adapted = crate::look::adapt_chrome(text, &look.symbols);
            prefixed(
                Span::styled(format!("{} ", look.symbols.warning), style),
                &adapted,
                style,
            )
        }
        Item::Reasoning(text) => reasoning(text, look, false),
        Item::Context(report) => crate::context::lines(report, look),
        Item::Report(report) => crate::report::lines(report, look),
        Item::A2ui(card) => crate::a2ui::lines(card, look),
        Item::TurnUsage(metrics) => turn_usage(metrics, look),
        Item::CacheMiss(miss) => cache_miss(miss, look),
    }
}

/// Whether a finished call is left out of the pane.
///
/// The setting hides the record of what ran. A call still in progress and one
/// waiting for approval are the work the reader has to see or answer, so they
/// are drawn either way.
fn hidden(call: &crate::transcript::ToolCall, expand: Option<&tool_expand::Frame<'_>>) -> bool {
    expand.is_some_and(|frame| frame.hides_finished()) && call.finished_activity()
}

/// A completed turn's footer, against the pane's right edge:
/// `14.5s · 145.8 tok/s · cache hit 99.6%`.
///
/// Only the figures the turn measured are drawn: one whose calls reported no
/// usage shows its time alone, and a zero never stands in for a missing count.
fn turn_usage(metrics: &TurnMetrics, look: &Look<'_>) -> Vec<Indented> {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(48);
    tool_line::push_elapsed(&mut text, metrics.elapsed_ms);
    let separator = format!(" {} ", look.symbols.separator);
    if let Some((tokens, ms)) = metrics.speed {
        let per_second = tokens as f64 * 1000.0 / ms as f64;
        _ = write!(text, "{separator}{per_second:.1} tok/s");
    }
    if let Some((read, prompt)) = metrics.cache {
        let percent = read as f64 * 100.0 / prompt as f64;
        let cache_label = i18n::ui(look.language, i18n::UiKey::TurnUsageCacheHit).to_lowercase();
        _ = write!(text, "{separator}{cache_label} {percent:.1}%");
    }
    let style = Style::default().fg(look.theme.core.muted);
    let line = right_aligned(
        vec![Span::styled(text, style)],
        usize::from(look.width),
        Style::default(),
        look.symbols.ellipsis,
    );
    vec![Indented::plain(line)]
}

/// `spans` against the right edge of a row `width` columns wide.
///
/// A row too narrow for them is cut with `ellipsis` rather than dropped, since
/// here the right side is all the row says.
pub(crate) fn right_aligned(
    spans: Vec<Span<'static>>,
    width: usize,
    fill: Style,
    ellipsis: &'static str,
) -> Line<'static> {
    if look::spans_width(&spans) < width {
        return look::split_row(Vec::new(), spans, width, fill, ellipsis);
    }
    Line::from(look::truncate_spans(spans, width, ellipsis))
}

/// The marker a request leaves when the provider had to serve it without its
/// cached prefix.
///
/// Drawn as one dim row: it belongs to the request above it and says what the
/// resend cost, and it is neither the model's answer nor an error the reader can
/// act on. The wording is the client's own, so it names the cause in words
/// rather than echoing the daemon's reason id, and it carries no part of the
/// prompt: the daemon never sends one.
fn cache_miss(miss: &crate::transcript::CacheMiss, look: &Look<'_>) -> Vec<Indented> {
    let style = Style::default().fg(look.theme.transcript.notice);
    let mut text = String::with_capacity(look.symbols.info.len() + 64);
    text.push_str(look.symbols.info);
    text.push_str(" cache miss: ");
    push_cache_miss_summary(miss, &mut text);
    vec![Indented::new(Line::from(Span::styled(text, style)), INDENT)]
}

/// Format [`crate::transcript::CacheMiss::summary`] as a single owned string.
pub(crate) fn cache_miss_summary(miss: &crate::transcript::CacheMiss) -> String {
    let mut out = String::with_capacity(48);
    push_cache_miss_summary(miss, &mut out);
    out
}

/// Append a cache-miss summary directly into `out`.
fn push_cache_miss_summary(miss: &crate::transcript::CacheMiss, out: &mut String) {
    out.push_str(miss.cause.label());
    out.push_str(", ~");
    if miss.missed_tokens >= 1_000_000 {
        use std::fmt::Write as _;
        if write!(out, "{:.1}M", miss.missed_tokens as f64 / 1_000_000.0).is_err() {
            // `fmt::Write` for `String` is infallible.
        }
    } else if miss.missed_tokens >= 1_000 {
        tool_line::push_u64(out, miss.missed_tokens / 1_000);
        out.push('K');
    } else {
        tool_line::push_u64(out, miss.missed_tokens);
    }
    out.push_str(" tokens resent");
}

/// The lines of one item, keeping a call's whole output as the text it came
/// from.
///
/// Everything but a tool call drawn expanded is a short list of lines and is
/// built here. That one case is one line per row of the output, and the pane
/// shows only its last rows, so the output is handed over as the borrowed text
/// and the pane makes the rows it draws; see [`wrap::Source`].
pub(crate) fn source<'a>(item: &Item, look: &Look<'_>, expand: Option<&tool_expand::Frame<'a>>) -> wrap::Source<'a> {
    let Item::Tool(call) = item else {
        return wrap::Source::built(lines(item, look, expand));
    };
    if hidden(call, expand) {
        return wrap::Source::built(Vec::new());
    }
    let mut retained = match expand {
        Some(expand) => expand.retained(&call.call_id),
        None => tool_line::Retained::default(),
    };
    retained.language = look.language;
    match tool_line::rows_with(call, look.theme, look.symbols, look.width, retained, look.spin) {
        tool_line::CallRows::Built(rows) => wrap::Source::built(rows),
        tool_line::CallRows::Expanded(expanded) => {
            let tool_line::Expanded {
                head,
                text,
                style,
                sides,
                foot,
            } = *expanded;
            wrap::Source::Output {
                head,
                text,
                style,
                indent: 0,
                sides: Some(sides),
                // A note never lands on a tool row: only user and assistant
                // messages can be addressed, so the card's closing row is the
                // only line below the output.
                tail: vec![foot],
            }
        }
    }
}

/// The reader's note on one message, drawn under it.
///
/// A note is one line by construction (`crate::notes::NoteStore::set`), so this
/// makes one [`Indented`] rather than a list. The label is the accent colour so
/// the note reads as the reader's mark rather than as part of the message, and
/// the text is dim so it never competes with the conversation it describes.
pub(crate) fn note(text: &str, look: &Look<'_>) -> Indented {
    let prefix = i18n::session(look.language, i18n::SessionKey::TranscriptNotePrefix);
    let line = Line::from(vec![
        Span::styled(prefix, Style::default().fg(look.theme.core.accent)),
        Span::styled(
            text.to_string(),
            Style::default()
                .fg(look.theme.transcript.notice)
                .add_modifier(Modifier::ITALIC),
        ),
    ]);
    Indented::new(line, prefix.width())
}

/// A committed assistant message.
pub(crate) fn answer(text: &str, look: &Look<'_>) -> Vec<Indented> {
    answer_with(text, look, false)
}

/// An assistant message still streaming into the open buffer.
pub(crate) fn open_answer(text: &str, look: &Look<'_>) -> Vec<Indented> {
    answer_with(text, look, true)
}

fn answer_with(text: &str, look: &Look<'_>, streaming: bool) -> Vec<Indented> {
    if look.markdown {
        return markdown::render(
            text,
            look.theme,
            look.symbols,
            look.width,
            markdown_options(look, streaming),
        );
    }
    plain_lines(text, Style::default().fg(look.theme.transcript.assistant_text), 0)
}

fn markdown_options(look: &Look<'_>, streaming: bool) -> markdown::Options {
    markdown::Options {
        visual_blocks: look.visual_blocks,
        charts: look.charts,
        streaming,
    }
}

/// An assistant message still streaming, drawn as Markdown, with the part of it
/// that more text cannot redraw; `None` when Markdown is off.
pub(crate) fn open_answer_settling(text: &str, look: &Look<'_>) -> Option<markdown::Rendered> {
    look.markdown
        .then(|| markdown::render_settling(text, look.theme, look.symbols, look.width, markdown_options(look, true)))
}

/// A message's reasoning: a header row, then the thought on a thin rail in
/// italic muted text.
///
/// The header row is there whether the block is still arriving or finished,
/// so the block's height is the same either way and a view held above it does
/// not move when the stream ends; only the glyph differs, turning while
/// `streaming`.
pub(crate) fn reasoning(text: &str, look: &Look<'_>, streaming: bool) -> Vec<Indented> {
    let muted = Style::default().fg(look.theme.core.muted);
    let glyph = if streaming { look.spin } else { look.symbols.thinking };
    let label = i18n::screen(look.language, ScreenKey::ThinkingLabel);
    let header = Line::from(vec![
        Span::styled(glyph, muted),
        Span::styled(" ", muted),
        Span::styled(label, muted),
    ]);
    let sides = look::thin_rail_sides(&look.symbols, Style::default().fg(look.theme.surface.dim), None);
    let body = muted.add_modifier(Modifier::ITALIC);
    let mut rows = Vec::with_capacity(text.lines().count() + 1);
    rows.push(Indented::plain(header));
    rows.extend(text.lines().map(|line| {
        let line = line.strip_suffix('\r').unwrap_or(line);
        Indented::boxed(Line::from(Span::styled(line.to_string(), body)), 0, sides)
    }));
    rows
}

/// Every line of `text` in one style, with `indent` kept on continuation rows.
fn plain_lines(text: &str, style: Style, indent: usize) -> Vec<Indented> {
    let pad: std::borrow::Cow<'static, str> = match indent {
        0 => std::borrow::Cow::Borrowed(""),
        INDENT => std::borrow::Cow::Borrowed(INDENT_PAD),
        other => std::borrow::Cow::Owned(" ".repeat(other)),
    };
    text.lines()
        .map(|line| {
            let body = if pad.is_empty() {
                line.to_string()
            } else {
                let mut buf = String::with_capacity(pad.len() + line.len());
                buf.push_str(&pad);
                buf.push_str(line);
                buf
            };
            Indented::new(Line::from(Span::styled(body, style)), indent)
        })
        .collect()
}

const INDENT_PAD: &str = const {
    assert!(INDENT == 2);
    "  "
};

/// A message the user sent, drawn as a rail card: the accent rail, a face
/// under the text where the terminal has backgrounds, one blank column each
/// side, and no padding rows. The blank row between blocks is what sets a turn
/// of the reader's own apart from the answer under it.
fn user_card(text: &str, look: &Look<'_>) -> Vec<Indented> {
    if text.is_empty() {
        return Vec::new();
    }
    let face = look
        .theme
        .depth
        .has_backgrounds()
        .then_some(look.theme.surface.surface)
        .filter(|color| *color != ratatui::style::Color::Reset);
    let fill = face.map_or_else(Style::default, |color| Style::default().bg(color));
    let sides = look::rail_sides(&look.symbols, Style::default().fg(look.theme.core.accent), face);
    let style = fill.fg(look.theme.transcript.user_text);
    let mut rows = Vec::new();
    // A message sent from this client still holds its attachment anchors; one
    // read back from the harness holds the markers they became. Both draw the
    // same chips.
    let text = crate::anchor::markers(text);
    rows.extend(text.lines().map(|line| {
        let line = line.strip_suffix('\r').unwrap_or(line);
        // An empty line still takes a row of the box.
        let spans = if line.is_empty() {
            vec![Span::styled(" ", style)]
        } else {
            chip_spans(line, style, &look.symbols, look.theme)
        };
        Indented::boxed(Line::from(spans), 0, sides)
    }));
    rows
}

/// `line` in `style`, with each `[Image #N]` marker drawn as the `📷 #N` chip
/// the draft showed, in the colour of its card.
pub(crate) fn chip_spans(line: &str, style: Style, symbols: &Symbols, theme: &Theme) -> Vec<Span<'static>> {
    const MARKER: &str = "[Image #";
    let mut spans = Vec::new();
    let mut rest = line;
    let mut plain = String::new();
    while let Some(at) = rest.find(MARKER) {
        plain.push_str(&rest[..at]);
        let after = &rest[at + MARKER.len()..];
        match crate::anchor::marker_number(after).filter(|(number, _)| *number > 0) {
            Some((number, taken)) => {
                if !plain.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut plain), style));
                }
                let chip = style
                    .fg(crate::anchor::color_in(crate::anchor::Kind::Image, number, theme))
                    .add_modifier(Modifier::BOLD);
                spans.push(Span::styled(
                    crate::anchor::label_in(crate::anchor::Kind::Image, number, symbols),
                    chip,
                ));
                rest = &after[taken..];
            }
            None => {
                plain.push_str(MARKER);
                rest = after;
            }
        }
    }
    plain.push_str(rest);
    if !plain.is_empty() || spans.is_empty() {
        spans.push(Span::styled(plain, style));
    }
    spans
}

/// One line per logical line, the first under `prefix` and the rest under it.
fn prefixed(prefix: Span<'static>, text: &str, style: Style) -> Vec<Indented> {
    if text.is_empty() {
        return Vec::new();
    }
    if !text.contains('\n') {
        let line = text.strip_suffix('\r').unwrap_or(text);
        return vec![Indented::new(
            Line::from(vec![prefix, Span::styled(line.to_string(), style)]),
            INDENT,
        )];
    }
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            let built = if index == 0 {
                Line::from(vec![prefix.clone(), Span::styled(line.to_string(), style)])
            } else {
                Line::from(vec![Span::raw(INDENT_PAD), Span::styled(line.to_string(), style)])
            };
            Indented::new(built, INDENT)
        })
        .collect()
}

/// Cells of text a description column has to leave on the pane to be worth
/// aligning to.
const MIN_READABLE: usize = 12;

/// The lines of a notice, each wrapped under what its row introduces.
///
/// Most notices are prose and hang under the bullet like every other item. A
/// `/help` listing is two columns, and a description that wraps back to the
/// row's first column reads as a new entry, so those rows hang under their own
/// description instead.
fn notice(text: &str, look: &Look<'_>) -> Vec<Indented> {
    let style = Style::default().fg(look.theme.transcript.notice);
    let prefix = Span::styled(format!("{} ", look.symbols.info), style);
    let prefix_width = UnicodeWidthStr::width(look.symbols.info) + 1;
    let width = usize::from(look.width);
    let adapted = crate::look::adapt_chrome(text, &look.symbols);
    adapted
        .lines()
        .enumerate()
        .map(|(index, line)| {
            let (built, offset) = if index == 0 {
                (
                    Line::from(vec![prefix.clone(), Span::styled(line.to_string(), style)]),
                    prefix_width,
                )
            } else {
                (
                    Line::from(vec![Span::raw(INDENT_PAD), Span::styled(line.to_string(), style)]),
                    INDENT,
                )
            };
            Indented::new(built, hang_column(line, offset, width))
        })
        .collect()
}

/// The column a wrapped notice row keeps.
///
/// It is the description's own column when that leaves a readable line, since
/// that is what makes a wrapped row read as the continuation of one entry. A
/// description too far right for the pane gives way to the row's own text,
/// which is never left of the row's first word.
fn hang_column(line: &str, offset: usize, width: usize) -> usize {
    let Some((text, description)) = row_columns(line) else {
        return offset;
    };
    if offset + description + MIN_READABLE <= width {
        offset + description
    } else {
        offset + text
    }
}

/// Where a listing row's own text and its description start, in cells.
///
/// A listing row is the shape `/help` prints: an indented row whose left column
/// is followed by a run of two or more spaces and then the description. Prose
/// that happens to hold two spaces is not one, because it is not indented.
fn row_columns(line: &str) -> Option<(usize, usize)> {
    let body = line.trim_start_matches(' ');
    if body.is_empty() || body.len() == line.len() {
        return None;
    }
    let text = UnicodeWidthStr::width(&line[..line.len() - body.len()]);
    let mut width = text;
    let mut spaces = 0usize;
    let mut seen = false;
    for character in body.chars() {
        let cells = UnicodeWidthChar::width(character).unwrap_or(0);
        width += cells;
        if character == ' ' {
            spaces += cells;
            continue;
        }
        if seen && spaces >= 2 {
            return Some((text, width - cells));
        }
        seen = true;
        spaces = 0;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::SymbolPreset;
    use crate::theme::depth::{self, ColorDepth};

    fn look_of(theme: &Theme, preset: SymbolPreset, width: u16) -> Look<'_> {
        Look {
            theme,
            symbols: preset.symbols(),
            width,
            markdown: true,
            visual_blocks: true,
            charts: true,
            language: horon_agent_tool_types::Language::En,
            spin: "⠋",
        }
    }

    fn rows(item: &Item, look: &Look<'_>) -> Vec<Line<'static>> {
        wrap::wrap_rows(lines(item, look, None), look.width)
    }

    fn plain(line: &Line<'_>) -> String {
        line.spans.iter().map(|span| span.content.as_ref()).collect()
    }

    #[test]
    fn a_user_message_is_a_rail_card_with_a_face_and_no_padding_rows() {
        let theme = Theme::default();
        let look = look_of(&theme, SymbolPreset::Unicode, 20);
        let rows = rows(&Item::User("hello\n\nthere".into()), &look);
        let text: Vec<String> = rows.iter().map(plain).collect();
        assert_eq!(text.len(), 3, "{text:?}");
        assert!(text[0].starts_with("▌ hello"), "{text:?}");
        assert_eq!(text[1].trim(), "▌");
        assert!(text[2].starts_with("▌ there"));
        for (row, line) in rows.iter().zip(&text) {
            assert_eq!(wrap::drawn_width(line), 20);
            assert_eq!(row.spans[0].style.fg, Some(theme.core.accent));
            assert!(
                row.spans
                    .iter()
                    .all(|span| span.style.bg == Some(theme.surface.surface))
            );
        }
        let word = rows[0]
            .spans
            .iter()
            .find(|span| span.content.contains("hello"))
            .unwrap();
        assert_eq!(word.style.fg, Some(theme.transcript.user_text));
    }

    #[test]
    fn a_user_message_without_backgrounds_keeps_the_rail_and_drops_the_face() {
        let theme = depth::adapt(&Theme::default(), ColorDepth::Ansi16);
        let look = look_of(&theme, SymbolPreset::Ascii, 20);
        let rows = rows(&Item::User("hi".into()), &look);
        assert_eq!(rows.len(), 1);
        assert!(plain(&rows[0]).starts_with("| hi"));
        assert!(rows[0].spans.iter().all(|span| span.style.bg.is_none()));
    }

    #[test]
    fn a_thinking_block_keeps_its_header_and_its_height_when_the_stream_ends() {
        let theme = Theme::default();
        let look = look_of(&theme, SymbolPreset::Unicode, 30);
        let streaming = wrap::wrap_rows(reasoning("first\nsecond line", &look, true), 30);
        let finished = wrap::wrap_rows(reasoning("first\nsecond line", &look, false), 30);
        assert_eq!(streaming.len(), 3);
        assert_eq!(streaming.len(), finished.len());
        assert_eq!(plain(&streaming[0]), "⠋ thinking");
        assert_eq!(plain(&finished[0]), "◇ thinking");
        assert!(plain(&finished[1]).starts_with("▏ first"));
        let body = finished[1]
            .spans
            .iter()
            .find(|span| span.content.contains("first"))
            .unwrap();
        assert_eq!(body.style.fg, Some(theme.core.muted));
        assert!(body.style.add_modifier.contains(Modifier::ITALIC));
        assert_eq!(finished[1].spans[0].style.fg, Some(theme.surface.dim));
    }

    #[test]
    fn a_warning_uses_the_warning_glyph_and_colour_and_a_notice_the_info_glyph() {
        let theme = Theme::default();
        let look = look_of(&theme, SymbolPreset::Unicode, 40);
        let warning = rows(&Item::Warning("disk is low".into()), &look);
        assert_eq!(plain(&warning[0]), "▲ disk is low");
        assert_eq!(warning[0].spans[0].style.fg, Some(theme.core.warning));
        let notice = rows(&Item::Notice("saved".into()), &look);
        assert_eq!(plain(&notice[0]), "• saved");
        assert_eq!(notice[0].spans[0].style.fg, Some(theme.transcript.notice));

        let ascii = look_of(&theme, SymbolPreset::Ascii, 40);
        assert_eq!(
            plain(&rows(&Item::Warning("disk is low".into()), &ascii)[0]),
            "! disk is low"
        );
    }

    #[test]
    fn a_wrapped_warning_hangs_under_its_text() {
        let theme = Theme::default();
        let look = look_of(&theme, SymbolPreset::Unicode, 14);
        let rows = rows(&Item::Warning("one two three four five".into()), &look);
        assert!(rows.len() >= 2);
        assert!(plain(&rows[1]).starts_with("  "), "{:?}", plain(&rows[1]));
    }

    #[test]
    fn the_turn_footer_is_one_right_aligned_muted_row() {
        let theme = Theme::default();
        let look = look_of(&theme, SymbolPreset::Unicode, 60);
        let metrics = TurnMetrics {
            elapsed_ms: 14_500,
            speed: Some((1458, 10_000)),
            cache: Some((996, 1000)),
        };
        let rows = rows(&Item::TurnUsage(metrics), &look);
        assert_eq!(rows.len(), 1);
        let text = plain(&rows[0]);
        assert_eq!(wrap::drawn_width(&text), 60);
        assert_eq!(text.trim_start(), "14.5s · 145.8 tok/s · cache hit 99.6%");
        assert!(text.starts_with("   "));
        let figures = rows[0]
            .spans
            .iter()
            .find(|span| span.content.contains("14.5s"))
            .unwrap();
        assert_eq!(figures.style.fg, Some(theme.core.muted));
    }

    #[test]
    fn a_footer_without_usage_shows_its_time_alone_and_a_narrow_one_never_overflows() {
        let theme = Theme::default();
        let alone = TurnMetrics {
            elapsed_ms: 2_000,
            speed: None,
            cache: None,
        };
        let look = look_of(&theme, SymbolPreset::Unicode, 30);
        assert_eq!(plain(&rows(&Item::TurnUsage(alone), &look)[0]).trim_start(), "2.0s");

        let full = TurnMetrics {
            elapsed_ms: 14_500,
            speed: Some((1458, 10_000)),
            cache: Some((996, 1000)),
        };
        let narrow = look_of(&theme, SymbolPreset::Unicode, 16);
        for row in rows(&Item::TurnUsage(full), &narrow) {
            assert!(wrap::drawn_width(&plain(&row)) <= 16, "{:?}", plain(&row));
        }
    }

    #[test]
    fn the_chip_markers_of_a_user_message_still_draw_in_the_card() {
        let theme = Theme::default();
        let look = look_of(&theme, SymbolPreset::Unicode, 40);
        let rows = rows(&Item::User("see [Image #1] please".into()), &look);
        assert_eq!(rows.len(), 1);
        assert!(plain(&rows[0]).contains("#1"), "{:?}", plain(&rows[0]));
        assert!(!plain(&rows[0]).contains("[Image"), "{:?}", plain(&rows[0]));
    }
}

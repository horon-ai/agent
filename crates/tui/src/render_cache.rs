//! What the transcript pane keeps from one frame to the next.
//!
//! A frame that changes nothing in the conversation would otherwise build every
//! visible block again: parse its Markdown, colour its code, lay out its card
//! and break it into rows. The cache keeps the wrapped rows of each block it
//! drew and hands them out again while nothing that decides their cells has
//! changed.
//!
//! What decides them, and where it is checked:
//!
//! - The look every block shares (theme and its colour depth, glyph preset,
//!   language, the Markdown, visual block and chart settings, the pane width) is
//!   compared once a frame ([`RenderCache::begin_frame`]); a difference drops
//!   everything, because every block was built against it.
//! - What belongs to one block is its [`Probe`]: the item's revision (it changes
//!   with every edit the transcript makes to the item), whether it is the first
//!   block, the note hung under it, for a tool call what its expansion and the
//!   hide-finished setting say, and the turning mark for a call that is running.
//!   A block whose probe differs from the one it was built under is built again.
//! - A block that has no built form to keep (a call drawn expanded borrows its
//!   output) is never cached.
//!
//! Nothing is kept for longer than a frame that did not use it: the entries not
//! asked for in a frame are dropped at its end ([`RenderCache::end_frame`]), so
//! memory follows the rows on screen rather than the length of the session.
//!
//! The answer still streaming is the one block that changes with every delta, so
//! it is kept in two parts: the rows of the lines no later text can change (see
//! `markdown::render_settling`), which are only ever appended to, and the rows
//! of the lines after them, which are built again when their text changes.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use horon_agent_tool_types::Language;
use ratatui::text::{Line, Span};

use crate::item_lines::{self, Look};
use crate::keys::Key;
use crate::theme::{Symbols, Theme};
use crate::tool_line::Retained;
use crate::wrap::{FromEnd, Indented, Source};

/// Most rows of one block kept wrapped; a taller block is wrapped for the
/// window asked of it, from the lines that are kept.
const MAX_KEPT_ROWS: usize = 1024;

/// A run of rows of one block, shared with the cache that built it.
#[derive(Clone)]
pub(crate) struct Part {
    rows: Rc<Vec<Line<'static>>>,
    range: Range<usize>,
}

impl Part {
    fn lines(&self) -> &[Line<'static>] {
        &self.rows[self.range.clone()]
    }
}

/// Rows built for one frame only, as a part of their own.
fn fresh(rows: Vec<Line<'static>>, out: &mut Vec<Part>) -> usize {
    let len = rows.len();
    if len > 0 {
        out.push(Part {
            rows: Rc::new(rows),
            range: 0..len,
        });
    }
    len
}

/// Add the rows of `rows` that lie `skip` rows above its end, at most `take`,
/// to `out`; each row taken is taken off `take`, and `skip` is spent on the rows
/// the window passes over.
fn window_of(rows: &Rc<Vec<Line<'static>>>, skip: &mut usize, take: &mut usize, out: &mut Vec<Part>) -> usize {
    let len = rows.len();
    if *take == 0 {
        return 0;
    }
    if *skip >= len {
        *skip -= len;
        return 0;
    }
    let end = len - *skip;
    *skip = 0;
    let start = end.saturating_sub(*take);
    *take -= end - start;
    out.push(Part {
        rows: Rc::clone(rows),
        range: start..end,
    });
    end - start
}

/// The rows the pane shows, oldest first.
///
/// They are shared with the cache rather than copied out of it, so a frame that
/// reuses what it built before makes no copy of a row; the widget that draws
/// them borrows from here ([`Rows::borrowed`]).
#[derive(Clone, Default)]
pub(crate) struct Rows {
    parts: Vec<Part>,
    len: usize,
}

impl Rows {
    /// `lines` as the rows of a frame.
    pub(crate) fn from_lines(lines: Vec<Line<'static>>) -> Self {
        let mut parts = Vec::new();
        let len = fresh(lines, &mut parts);
        Self { parts, len }
    }

    /// The rows gathered newest block first, in the order they are drawn.
    pub(crate) fn from_newest_first(mut parts: Vec<Part>) -> Self {
        parts.reverse();
        let len = parts.iter().map(|part| part.range.len()).sum();
        Self { parts, len }
    }

    /// How many rows there are.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Whether there are none.
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The rows, top to bottom.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Line<'static>> {
        self.parts.iter().flat_map(|part| part.lines().iter())
    }

    /// The rows as lines of their own.
    pub(crate) fn to_vec(&self) -> Vec<Line<'static>> {
        self.iter().cloned().collect()
    }

    /// The rows as lines that borrow their text from these, for a widget that
    /// takes its lines by value: a row costs the list of its spans and not a copy
    /// of every string in them.
    pub(crate) fn borrowed(&self) -> Vec<Line<'_>> {
        self.iter()
            .map(|line| Line {
                style: line.style,
                alignment: line.alignment,
                spans: line
                    .spans
                    .iter()
                    .map(|span| Span {
                        style: span.style,
                        content: Cow::Borrowed(span.content.as_ref()),
                    })
                    .collect(),
            })
            .collect()
    }
}

/// What a tool call's card is drawn with beyond the call itself: how the reader
/// has expanded it, and whether finished calls are hidden.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ToolStamp {
    key: Option<Key>,
    expanded: bool,
    kept: bool,
    selected: bool,
    previews_off: bool,
    hides_finished: bool,
}

impl ToolStamp {
    pub(crate) fn of(retained: &Retained<'_>, hides_finished: bool) -> Self {
        Self {
            key: retained.key,
            expanded: retained.text.is_some(),
            kept: retained.kept,
            selected: retained.selected,
            previews_off: retained.previews_off,
            hides_finished,
        }
    }
}

/// Everything that decides one block's cells besides the look the frame shares.
pub(crate) struct Probe<'a> {
    /// The item's revision.
    pub(crate) revision: u64,
    /// Whether nothing is drawn above the block.
    pub(crate) first: bool,
    /// The reader's note under the block.
    pub(crate) note: Option<&'a str>,
    /// How a tool call is expanded, for a tool call.
    pub(crate) tool: Option<ToolStamp>,
    /// The turning mark, for a call that is running.
    pub(crate) spin: Option<&'static str>,
}

/// The owned form of a [`Probe`], kept with the rows built under it.
struct Stamp {
    revision: u64,
    first: bool,
    note: Option<Box<str>>,
    tool: Option<ToolStamp>,
    spin: Option<&'static str>,
}

impl Stamp {
    fn of(probe: &Probe<'_>) -> Self {
        Self {
            revision: probe.revision,
            first: probe.first,
            note: probe.note.map(Box::from),
            tool: probe.tool,
            spin: probe.spin,
        }
    }

    fn is(&self, probe: &Probe<'_>) -> bool {
        self.revision == probe.revision
            && self.first == probe.first
            && self.note.as_deref() == probe.note
            && self.tool == probe.tool
            && self.spin == probe.spin
    }
}

/// The last rows of a block, wrapped: as many as were asked for so far, or all
/// of them once the block turned out to be shorter than that.
///
/// A frame wraps only the rows its window shows, as it always did; the rows are
/// kept so the next frame needs none, and a window reaching further up asks for
/// more, doubling what is held so a view moving one row at a time does not wrap
/// the block again on every step.
#[derive(Default)]
struct Suffix {
    rows: Rc<Vec<Line<'static>>>,
    complete: bool,
}

impl Suffix {
    fn covers(&self, need: usize) -> bool {
        self.complete || self.rows.len() >= need
    }

    /// How many rows to hold so `need` are covered, growing geometrically.
    fn ask(&self, need: usize) -> usize {
        need.max(self.rows.len().saturating_mul(2)).min(MAX_KEPT_ROWS)
    }

    fn fill(&mut self, rows: Vec<Line<'static>>, asked: usize) {
        self.complete = rows.len() < asked;
        self.rows = Rc::new(rows);
    }
}

/// One block's lines and the last of its rows.
struct Entry {
    stamp: Stamp,
    used: u64,
    source: Source<'static>,
    suffix: Suffix,
}

impl Entry {
    /// The rows `want` names, wrapping more of the block only when the rows kept
    /// do not reach that far.
    fn window(&mut self, width: u16, want: FromEnd, out: &mut Vec<Part>) -> usize {
        let need = want.skip.saturating_add(want.count);
        if need > MAX_KEPT_ROWS {
            return fresh(self.source.rows_from_end(width, want), out);
        }
        if !self.suffix.covers(need) {
            let asked = self.suffix.ask(need);
            let rows = self.source.rows_from_end(width, FromEnd::new(0, asked));
            self.suffix.fill(rows, asked);
        }
        let (mut skip, mut take) = (want.skip, want.count);
        window_of(&self.suffix.rows, &mut skip, &mut take, out)
    }
}

/// The look every block of a frame is built against, but for the width.
struct Env {
    theme: Theme,
    symbols: Symbols,
    language: Language,
    markdown: bool,
    visual_blocks: bool,
    charts: bool,
    width: u16,
}

impl Env {
    fn of(look: &Look<'_>) -> Self {
        Self {
            theme: look.theme.clone(),
            symbols: look.symbols,
            language: look.language,
            markdown: look.markdown,
            visual_blocks: look.visual_blocks,
            charts: look.charts,
            width: look.width,
        }
    }

    /// Whether `look` differs from this one in anything but the width.
    fn shares(&self, look: &Look<'_>) -> bool {
        self.symbols == look.symbols
            && self.language == look.language
            && self.markdown == look.markdown
            && self.visual_blocks == look.visual_blocks
            && self.charts == look.charts
            && self.theme == *look.theme
    }
}

/// The answer still streaming, in the two parts it is kept in.
struct Stream {
    first: bool,
    used: u64,
    /// The text whose lines are final, which is the start of every text this
    /// stream is drawn for.
    prefix: String,
    /// The last rows of those lines, and of the blank row above the block unless
    /// it is the first.
    settled: Suffix,
    /// How many rows the settled lines occupy in all.
    settled_height: usize,
    /// The text after the prefix the tail was built from.
    tail_text: String,
    /// The rows of the lines after the prefix.
    tail: Rc<Vec<Line<'static>>>,
    tail_built: bool,
}

impl Stream {
    fn new(first: bool, look: &Look<'_>) -> Self {
        // Nothing is settled yet: all there is above the tail is the blank row
        // that separates the block from the one before it.
        let blank = (!first).then(|| Indented::plain(Line::default()));
        let rows = rows_of(blank.into_iter().collect(), look.width);
        Self {
            first,
            used: 0,
            prefix: String::new(),
            settled_height: rows.len(),
            settled: Suffix {
                rows: Rc::new(rows),
                complete: true,
            },
            tail_text: String::new(),
            tail: Rc::default(),
            tail_built: false,
        }
    }

    /// Make `lines`, preceded by the blank row unless the block is first, the
    /// settled part, wrapping the last `need` rows of it.
    fn settle(&mut self, lines: Vec<Indented>, look: &Look<'_>, need: usize) {
        let mut all = Vec::with_capacity(lines.len() + 1);
        if !self.first {
            all.push(Indented::plain(Line::default()));
        }
        all.extend(lines);
        let source = Source::built(all);
        self.settled_height = source.height(look.width);
        let asked = need.min(MAX_KEPT_ROWS);
        self.settled
            .fill(source.rows_from_end(look.width, FromEnd::new(0, asked)), asked);
    }

    /// Bring the rows up to date with `text`, building only what follows the
    /// lines that were already final, and wrapping `need` rows from the end of
    /// it at most when this is the first time lines settle.
    fn advance(&mut self, text: &str, look: &Look<'_>, need: usize) {
        let tail_text = &text[self.prefix.len()..];
        if self.tail_built && self.tail_text == tail_text {
            return;
        }
        let (mut lines, settled_bytes, settled_lines) = match item_lines::open_answer_settling(tail_text, look) {
            Some(rendered) => (rendered.lines, rendered.settled_bytes, rendered.settled_lines),
            None => (item_lines::open_answer(tail_text, look), 0, 0),
        };
        let tail = lines.split_off(settled_lines);
        if settled_lines > 0 {
            if self.prefix.is_empty() {
                // Nothing settled yet: only the rows the frame can ask for are
                // wrapped, and the rest is counted.
                self.settle(lines, look, need);
            } else {
                let rows = rows_of(lines, look.width);
                self.settled_height += rows.len();
                Rc::make_mut(&mut self.settled.rows).extend(rows);
            }
            self.prefix.push_str(&tail_text[..settled_bytes]);
        }
        self.tail_text.clear();
        self.tail_text.push_str(&tail_text[settled_bytes..]);
        self.tail = Rc::new(rows_of(tail, look.width));
        self.tail_built = true;
    }

    /// Wrap more of the settled part, when a window reaches above the rows held.
    fn reach(&mut self, look: &Look<'_>, need: usize) {
        let held = need.saturating_sub(self.tail.len());
        if self.settled.covers(held) {
            return;
        }
        let lines = item_lines::open_answer_settling(&self.prefix, look).map_or_else(Vec::new, |rendered| {
            let mut lines = rendered.lines;
            lines.truncate(rendered.settled_lines);
            lines
        });
        let asked = self.settled.ask(held);
        self.settle(lines, look, asked);
    }

    fn height(&self) -> usize {
        self.settled_height + self.tail.len()
    }
}

/// Every row of `lines` wrapped at `width`.
fn rows_of(lines: Vec<Indented>, width: u16) -> Vec<Line<'static>> {
    Source::built(lines).rows_from_end(width, FromEnd::new(0, usize::MAX))
}

/// The rows the transcript pane built in earlier frames.
#[derive(Default)]
pub(crate) struct RenderCache {
    env: Option<Env>,
    blocks: HashMap<usize, Entry>,
    stream: Option<Stream>,
    frame: u64,
}

impl RenderCache {
    /// Start a frame drawn with `look`. Everything kept was built against the
    /// look of an earlier frame and is dropped when this one differs.
    pub(crate) fn begin_frame(&mut self, look: &Look<'_>) {
        match &mut self.env {
            Some(env) if env.shares(look) => {
                if env.width != look.width {
                    env.width = look.width;
                    self.blocks.clear();
                    self.stream = None;
                }
            }
            env => {
                *env = Some(Env::of(look));
                self.blocks.clear();
                self.stream = None;
            }
        }
        self.frame += 1;
    }

    /// End the frame: what it did not use is let go.
    pub(crate) fn end_frame(&mut self) {
        let frame = self.frame;
        self.blocks.retain(|_, entry| entry.used == frame);
        if self.stream.as_ref().is_some_and(|stream| stream.used != frame) {
            self.stream = None;
        }
    }

    /// The rows of the block at `index` that `want` names, newest rows last in
    /// the part and the part pushed onto `out`; how many rows that is.
    ///
    /// `build` is asked for the block's lines only when the rows kept were built
    /// under a different probe. A block whose lines borrow what they draw (a call
    /// drawn expanded) is wrapped for this frame and not kept.
    pub(crate) fn item_rows<'a>(
        &mut self,
        index: usize,
        probe: &Probe<'_>,
        width: u16,
        want: FromEnd,
        build: impl FnOnce() -> Source<'a>,
        out: &mut Vec<Part>,
    ) -> usize {
        let frame = self.frame;
        let hit = self.blocks.get_mut(&index).is_some_and(|entry| {
            let hit = entry.stamp.is(probe);
            if hit {
                entry.used = frame;
            }
            hit
        });
        if !hit {
            match build() {
                Source::Built(lines) => {
                    self.blocks.insert(
                        index,
                        Entry {
                            stamp: Stamp::of(probe),
                            used: frame,
                            source: Source::built(lines),
                            suffix: Suffix::default(),
                        },
                    );
                }
                source @ Source::Output { .. } => {
                    self.blocks.remove(&index);
                    return fresh(source.rows_from_end(width, want), out);
                }
            }
        }
        match self.blocks.get_mut(&index) {
            Some(entry) => entry.window(width, want, out),
            None => 0,
        }
    }

    /// The rows of the answer being streamed that `want` names, pushed onto
    /// `out`; how many rows that is.
    pub(crate) fn answer_rows(
        &mut self,
        text: &str,
        look: &Look<'_>,
        first: bool,
        want: FromEnd,
        out: &mut Vec<Part>,
    ) -> usize {
        let need = want.skip.saturating_add(want.count);
        let stream = self.stream_for(text, look, first, need);
        let held = need.saturating_sub(stream.tail.len());
        if held > MAX_KEPT_ROWS && stream.settled_height >= MAX_KEPT_ROWS && !stream.settled.covers(held) {
            // At most `MAX_KEPT_ROWS` settled rows are held; a window reaching
            // above them is wrapped for this frame from the whole text, as a
            // kept block's is, without first wrapping the rows that would not
            // reach it.
            let mut lines = Vec::new();
            if !first {
                lines.push(Indented::plain(Line::default()));
            }
            lines.extend(item_lines::open_answer(text, look));
            return fresh(Source::built(lines).rows_from_end(look.width, want), out);
        }
        stream.reach(look, need);
        let (mut skip, mut take) = (want.skip, want.count);
        let tail = window_of(&stream.tail, &mut skip, &mut take, out);
        tail + window_of(&stream.settled.rows, &mut skip, &mut take, out)
    }

    /// How many rows the answer being streamed occupies.
    pub(crate) fn answer_height(&mut self, text: &str, look: &Look<'_>, first: bool) -> usize {
        self.stream_for(text, look, first, 0).height()
    }

    fn stream_for(&mut self, text: &str, look: &Look<'_>, first: bool, need: usize) -> &mut Stream {
        let reusable = self
            .stream
            .as_ref()
            .is_some_and(|stream| stream.first == first && text.starts_with(&stream.prefix));
        if !reusable {
            self.stream = None;
        }
        let used = self.frame;
        let stream = self.stream.get_or_insert_with(|| Stream::new(first, look));
        stream.used = used;
        stream.advance(text, look, need);
        stream
    }

    /// Rows built for this frame alone, as the pane draws them.
    pub(crate) fn fresh_rows(rows: Vec<Line<'static>>, out: &mut Vec<Part>) -> usize {
        fresh(rows, out)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::style::Color;

    use super::*;
    use crate::app::App;
    use crate::theme::SymbolPreset;
    use crate::theme::depth::{self, ColorDepth};
    use crate::transcript::Transcript;

    fn app() -> App {
        let (_sender, receiver) = mpsc::channel();
        App::new("render cache".to_string(), receiver)
    }

    /// One frame drawn on a terminal of its own: the app, and with it the cache,
    /// is the only thing that carries over from the frame before.
    fn screen(app: &mut App, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
        crate::draw(&mut terminal, app).expect("draw");
        terminal.backend().buffer().clone()
    }

    fn text(buffer: &Buffer) -> Vec<String> {
        let width = buffer.area.width;
        (0..buffer.area.height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect()
    }

    fn has_row(rows: &[String], starts_with: &str) -> bool {
        rows.iter().any(|row| row.trim_end().starts_with(starts_with))
    }

    /// The colour of the first cell showing `glyph`.
    fn colour_of(buffer: &Buffer, glyph: &str) -> Color {
        buffer
            .content
            .iter()
            .find(|cell| cell.symbol() == glyph)
            .unwrap_or_else(|| panic!("no {glyph:?} on the screen"))
            .fg
    }

    #[test]
    fn a_narrower_pane_wraps_a_kept_answer_again() {
        let mut app = app();
        app.transcript.push_user("question");
        app.transcript
            .push_assistant("alpha beta gamma delta epsilon zeta eta theta iota kappa");
        let wide = text(&screen(&mut app, 70, 12));
        assert!(
            has_row(&wide, "alpha beta gamma delta epsilon zeta eta theta iota kappa"),
            "{wide:#?}"
        );
        let narrow = text(&screen(&mut app, 24, 12));
        assert!(has_row(&narrow, "alpha beta gamma delta"), "{narrow:#?}");
        assert!(has_row(&narrow, "epsilon zeta eta theta"), "{narrow:#?}");
        assert!(has_row(&narrow, "iota kappa"), "{narrow:#?}");
        let wide_again = text(&screen(&mut app, 70, 12));
        assert_eq!(wide_again, wide);
    }

    #[test]
    fn a_streamed_delta_shows_its_words_on_the_next_frame() {
        let mut app = app();
        app.transcript.push_user("question");
        app.transcript.text_delta(Some("m1"), "The first part. ");
        assert!(has_row(&text(&screen(&mut app, 60, 12)), "The first part."));
        app.transcript
            .text_delta(Some("m1"), "And then more words\n\n- item one\n");
        let second = text(&screen(&mut app, 60, 12));
        assert!(has_row(&second, "The first part. And then more words"), "{second:#?}");
        assert!(second.iter().any(|row| row.contains("item one")), "{second:#?}");
        app.transcript.text_delta(Some("m1"), "- item two");
        let third = text(&screen(&mut app, 60, 12));
        assert!(third.iter().any(|row| row.contains("item two")), "{third:#?}");
        assert!(third.iter().any(|row| row.contains("item one")), "{third:#?}");
        // Committing the message moves it out of the open buffer and draws the same words.
        app.transcript.text_done();
        let done = text(&screen(&mut app, 60, 12));
        assert!(done.iter().any(|row| row.contains("item two")), "{done:#?}");
    }

    #[test]
    fn a_replaced_streaming_answer_does_not_keep_the_text_it_replaced() {
        let mut app = app();
        app.transcript
            .text_delta(Some("m1"), "first draft line\n\nsecond draft line\n");
        let before = text(&screen(&mut app, 60, 12));
        assert!(has_row(&before, "first draft line"), "{before:#?}");
        app.transcript
            .text_replace(Some("m1"), "rewritten line\n\nsecond draft line\n");
        let after = text(&screen(&mut app, 60, 12));
        assert!(has_row(&after, "rewritten line"), "{after:#?}");
        assert!(!after.iter().any(|row| row.contains("first draft")), "{after:#?}");
    }

    #[test]
    fn a_new_colour_depth_redraws_every_kept_block_in_its_colours() {
        let mut app = app();
        app.transcript.push_user("hello");
        let before = colour_of(&screen(&mut app, 40, 8), "▌");
        assert!(matches!(before, Color::Rgb(..)), "{before:?}");
        app.theme = depth::adapt(&app.theme.clone(), ColorDepth::Ansi16);
        let after = colour_of(&screen(&mut app, 40, 8), "▌");
        assert!(!matches!(after, Color::Rgb(..)), "{after:?}");
        assert_ne!(before, after);
    }

    #[test]
    fn a_changed_theme_colour_reaches_a_block_drawn_before_it() {
        let mut app = app();
        app.transcript.push_user("hello");
        let before = colour_of(&screen(&mut app, 40, 8), "▌");
        let wanted = Color::Rgb(1, 2, 3);
        assert_ne!(before, wanted);
        app.theme.core.accent = wanted;
        let after = colour_of(&screen(&mut app, 40, 8), "▌");
        assert_ne!(after, before);
    }

    #[test]
    fn a_new_glyph_preset_redraws_kept_cards_with_its_marks() {
        let mut app = app();
        app.transcript.tool_start("c1", "read");
        app.transcript.tool_input("c1", "{\"path\":\"a.rs\"}");
        app.transcript.tool_done("c1", "read", Some("ok"), None);
        let unicode = text(&screen(&mut app, 60, 8));
        assert!(unicode.iter().any(|row| row.contains('✓')), "{unicode:#?}");
        app.symbols = SymbolPreset::Ascii.symbols();
        let ascii = text(&screen(&mut app, 60, 8));
        assert!(!ascii.iter().any(|row| row.contains('✓')), "{ascii:#?}");
        assert!(ascii.iter().any(|row| row.contains("read")), "{ascii:#?}");
    }

    #[test]
    fn a_call_that_finishes_replaces_its_running_card() {
        let mut app = app();
        app.transcript.tool_start("c1", "read");
        app.transcript.tool_input("c1", "{\"path\":\"a.rs\"}");
        let running = text(&screen(&mut app, 60, 8));
        assert!(running.iter().any(|row| row.contains("⠋ read")), "{running:#?}");
        app.transcript.tool_exec("c1");
        app.transcript
            .tool_done("c1", "read", Some("first line\nsecond line"), None);
        let done = text(&screen(&mut app, 60, 8));
        assert!(done.iter().any(|row| row.contains("✓ read")), "{done:#?}");
        assert!(!done.iter().any(|row| row.contains('⠋')), "{done:#?}");
        assert!(done.iter().any(|row| row.contains("second line")), "{done:#?}");
    }

    #[test]
    fn a_result_landing_on_an_older_call_redraws_that_call() {
        let mut app = app();
        app.transcript.tool_start("c1", "read");
        app.transcript.tool_input("c1", "{\"path\":\"a.rs\"}");
        app.transcript.tool_start("c2", "grep");
        app.transcript.tool_input("c2", "{\"pattern\":\"needle\"}");
        app.transcript.tool_done("c2", "grep", Some("found it"), None);
        let before = text(&screen(&mut app, 60, 12));
        assert!(before.iter().any(|row| row.contains("⠋ read")), "{before:#?}");
        app.transcript.tool_done("c1", "read", Some("contents of a"), None);
        let after = text(&screen(&mut app, 60, 12));
        assert!(after.iter().any(|row| row.contains("✓ read")), "{after:#?}");
        assert!(after.iter().any(|row| row.contains("contents of a")), "{after:#?}");
    }

    #[test]
    fn expanding_a_cut_call_shows_the_rest_of_its_output_and_folding_hides_it() {
        let mut app = app();
        let output: String = (0..40).map(|row| format!("output row {row}\n")).collect();
        app.transcript.tool_start("c1", "bash");
        app.transcript.tool_input("c1", "{\"command\":\"ls\"}");
        app.transcript.tool_done("c1", "bash", Some(&output), None);
        let cut = text(&screen(&mut app, 60, 60));
        assert!(!cut.iter().any(|row| row.contains("output row 39")), "{cut:#?}");
        assert!(app.transcript.toggle_expand());
        let open = text(&screen(&mut app, 60, 60));
        assert!(open.iter().any(|row| row.contains("output row 39")), "{open:#?}");
        assert!(app.transcript.toggle_expand());
        let folded = text(&screen(&mut app, 60, 60));
        assert_eq!(folded, cut);
    }

    #[test]
    fn a_running_card_turns_with_the_spinner_between_frames() {
        let mut app = app();
        app.transcript.tool_start("c1", "read");
        app.transcript.tool_input("c1", "{\"path\":\"a.rs\"}");
        app.motion_frame = 0;
        let first = text(&screen(&mut app, 60, 8));
        assert!(first.iter().any(|row| row.contains("⠋ read")), "{first:#?}");
        app.motion_frame = 1;
        let second = text(&screen(&mut app, 60, 8));
        assert!(second.iter().any(|row| row.contains("⠙ read")), "{second:#?}");
        assert!(!second.iter().any(|row| row.contains("⠋ read")), "{second:#?}");
    }

    #[test]
    fn arguments_arriving_for_a_running_call_show_on_the_next_frame() {
        let mut app = app();
        app.transcript.tool_start("c1", "read");
        let bare = text(&screen(&mut app, 60, 8));
        assert!(bare.iter().any(|row| row.contains("read")), "{bare:#?}");
        assert!(!bare.iter().any(|row| row.contains("src/lib.rs")), "{bare:#?}");
        app.transcript.tool_input("c1", "{\"path\":\"src/");
        app.transcript.tool_input("c1", "lib.rs\"}");
        let with_argument = text(&screen(&mut app, 60, 8));
        assert!(
            with_argument.iter().any(|row| row.contains("src/lib.rs")),
            "{with_argument:#?}"
        );
    }

    #[test]
    fn an_answer_to_an_approval_request_redraws_the_call_that_waited_for_it() {
        let mut app = app();
        app.transcript.tool_start("c1", "bash");
        app.transcript.tool_input("c1", "{\"command\":\"rm -rf target\"}");
        app.transcript.tool_done(
            "c1",
            "bash",
            None,
            Some("Request req-7 is queued; answer it through the approval surface. Nothing was executed."),
        );
        app.transcript.park_request("req-7");
        let waiting = text(&screen(&mut app, 80, 8));
        assert!(waiting.iter().any(|row| row.contains("needs approval")), "{waiting:#?}");
        app.transcript
            .decide_request("req-7", crate::transcript::Decision::Denied);
        let decided = text(&screen(&mut app, 80, 8));
        assert!(
            !decided.iter().any(|row| row.contains("needs approval")),
            "{decided:#?}"
        );
        assert!(decided.iter().any(|row| row.contains("denied")), "{decided:#?}");
    }

    #[test]
    fn a_turn_that_ends_under_a_running_call_stops_its_spinner() {
        let mut app = app();
        app.transcript.tool_start("c1", "read");
        app.transcript.tool_input("c1", "{\"path\":\"a.rs\"}");
        let running = text(&screen(&mut app, 60, 8));
        assert!(running.iter().any(|row| row.contains("⠋ read")), "{running:#?}");
        app.transcript.end_running_tools(true);
        let stopped = text(&screen(&mut app, 60, 8));
        assert!(!stopped.iter().any(|row| row.contains('⠋')), "{stopped:#?}");
        assert!(stopped.iter().any(|row| row.contains("cancelled")), "{stopped:#?}");
    }

    #[test]
    fn a_note_added_under_a_kept_message_shows_on_the_next_frame() {
        let mut app = app();
        app.session_id = Some("session-1".to_string());
        app.transcript.push_user("first question");
        app.transcript.push_assistant("the answer");
        let plain = text(&screen(&mut app, 60, 12));
        assert!(!plain.iter().any(|row| row.contains("note:")), "{plain:#?}");
        let keyed = crate::notes::keyed(app.transcript.items(), app.transcript.stored_ids());
        let target = keyed.into_iter().flatten().last().expect("a message to note");
        app.notes
            .set("session-1", target.key, target.address, "check the return value")
            .expect("note");
        let noted = text(&screen(&mut app, 60, 12));
        assert!(
            noted.iter().any(|row| row.contains("note: check the return value")),
            "{noted:#?}"
        );
    }

    #[test]
    fn switching_to_another_conversation_draws_the_new_one_only() {
        let mut app = app();
        app.transcript.push_user("old question");
        app.transcript.push_assistant("old answer");
        let old = text(&screen(&mut app, 60, 12));
        assert!(old.iter().any(|row| row.contains("old answer")), "{old:#?}");
        let mut other = Transcript::new();
        other.push_user("new question");
        other.push_assistant("new answer");
        app.transcript = other;
        let new = text(&screen(&mut app, 60, 12));
        assert!(new.iter().any(|row| row.contains("new answer")), "{new:#?}");
        assert!(!new.iter().any(|row| row.contains("old")), "{new:#?}");
        app.transcript.clear();
        app.transcript.push_notice("cleared and started again");
        let cleared = text(&screen(&mut app, 60, 12));
        assert!(cleared.iter().any(|row| row.contains("cleared and started again")));
        assert!(!cleared.iter().any(|row| row.contains("new answer")), "{cleared:#?}");
    }

    #[test]
    fn a_block_dropped_from_the_middle_does_not_leave_its_rows_under_the_next_one() {
        let mut app = app();
        app.transcript.push_user("keep this question");
        app.transcript.push_queued("queued one");
        app.transcript.push_notice("a notice after it");
        let before = text(&screen(&mut app, 60, 12));
        assert!(
            before.iter().any(|row| row.contains("a notice after it")),
            "{before:#?}"
        );
        app.transcript.retract_queued("queued one", 0);
        let after = text(&screen(&mut app, 60, 12));
        assert!(after.iter().any(|row| row.contains("a notice after it")), "{after:#?}");
        assert!(after.iter().any(|row| row.contains("keep this question")), "{after:#?}");
    }

    /// The rows of `text` as an open answer, built the way a frame without a
    /// cache builds them.
    fn rebuilt(text: &str, look: &Look<'_>, first: bool, want: FromEnd) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if !first {
            lines.push(Indented::plain(Line::default()));
        }
        lines.extend(item_lines::open_answer(text, look));
        Source::built(lines).rows_from_end(look.width, want)
    }

    fn kept(cache: &mut RenderCache, text: &str, look: &Look<'_>, first: bool, want: FromEnd) -> Vec<Line<'static>> {
        let mut parts = Vec::new();
        cache.answer_rows(text, look, first, want, &mut parts);
        Rows::from_newest_first(parts).to_vec()
    }

    const ANSWER: &str = "## Heading\n\nA paragraph with `code` and **bold** words that wraps around the pane.\n\n\
        - one\n- two with a longer line that wraps around the pane as well\n\n\
        | a | b |\n| - | - |\n| 1 | 2 |\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n\
        한글 문장은 두 칸을 차지합니다.\n\n> quoted\n\n---\n\nlast words";

    #[test]
    fn a_long_answer_streamed_at_once_still_shows_rows_far_above_its_end() {
        let app = app();
        let look = Look::new(&app, 60);
        let long: String = (0..1500).map(|row| format!("row {row:04}\n\n")).collect();
        let mut cache = RenderCache::default();
        cache.begin_frame(&look);
        let want = FromEnd::new(2400, 6);
        let rows = kept(&mut cache, &long, &look, false, want);
        assert_eq!(rows, rebuilt(&long, &look, false, want));
        let shown: Vec<String> = rows
            .iter()
            .map(|row| row.spans.iter().map(|span| span.content.as_ref()).collect())
            .collect();
        // About 600 rows from the top of 3,000: one of the first thousand lines.
        assert!(shown.iter().any(|row| row.contains("row 0")), "{shown:#?}");
    }

    #[test]
    fn a_streaming_answer_kept_in_parts_equals_the_one_built_whole_at_every_length() {
        let app = app();
        for width in [20, 37, 80] {
            let look = Look::new(&app, width);
            for first in [true, false] {
                let mut cache = RenderCache::default();
                cache.begin_frame(&look);
                let mut length = 0;
                for character in ANSWER.chars() {
                    length += character.len_utf8();
                    let text = &ANSWER[..length];
                    for want in [
                        FromEnd::new(0, 9),
                        FromEnd::new(0, 500),
                        FromEnd::new(4, 11),
                        FromEnd::new(60, 30),
                    ] {
                        let expected = rebuilt(text, &look, first, want);
                        assert_eq!(
                            kept(&mut cache, text, &look, first, want),
                            expected,
                            "width {width}, first {first}, {want:?}, after {text:?}"
                        );
                    }
                    let whole = rebuilt(text, &look, first, FromEnd::new(0, usize::MAX)).len();
                    assert_eq!(cache.answer_height(text, &look, first), whole, "height after {text:?}");
                    cache.end_frame();
                    cache.begin_frame(&look);
                }
            }
        }
    }
}

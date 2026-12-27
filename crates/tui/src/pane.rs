//! Measure and draw the visible rows of the transcript.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::render_cache::{Part, Probe, RenderCache, Rows, ToolStamp};
use crate::transcript::{Item, ToolState, Transcript};
use crate::{app::App, item_lines, notes, scroll, tool_expand, wrap};

#[path = "welcome.rs"]
mod welcome;

/// The transcript pane: the rows on screen, and the follow-bottom indicator.
///
/// Lines are wrapped here rather than by the widget: a logical line that wraps
/// over the pane width occupies more than one row, so trimming logical lines
/// first would push the newest rows off the bottom of the pane.
///
/// Items are walked from the newest one so the work is bounded by the pane: a
/// turn in flight redraws as its text arrives, and wrapping the whole
/// conversation on every one of those frames would cost more as the session
/// grows.
///
/// A message that is still streaming is drawn first as the newest entry, so
/// text appears while it arrives instead of all at once when the turn ends.
/// It is not also in `items`, and `finish_stream` moves it there exactly once.
///
/// A view held above the end is a different walk: the content is measured once,
/// the rows below it are skipped by whole blocks, and only the block holding the
/// bottom edge of the view is wrapped again. That is what keeps a frame's cost at
/// the visible rows plus the scroll offset rather than the whole conversation.
pub(crate) fn transcript_pane(app: &mut App, width: u16, height: u16) -> Pane {
    // Noticed before anything is drawn: a delta that lands between two frames is
    // what the indicator calls new output, whether or not it added a row.
    let (answer, thought) = app.transcript.streamed();
    let mark = scroll::Mark::new(app.transcript.items().len(), answer, thought);
    app.scroll.observe(mark);
    // A note hangs under the message its key names, and the keys only matter to
    // a session that has a note: only then are they brought up to date, once,
    // for every walk this frame makes.
    if app
        .session_id
        .as_deref()
        .is_some_and(|session| app.notes.count(session) > 0)
    {
        app.note_keys.refresh(&app.transcript);
    }
    // Taken out of the app for the frame, so the walks below may borrow the rest
    // of it; it goes back before the frame returns.
    let mut cache = std::mem::take(&mut app.render_cache);
    cache.begin_frame(&item_lines::Look::new(app, width));
    let view = usize::from(height.max(1));
    // The indicator spends the pane's bottom row while it is drawn, so the
    // content is measured against the rows it may actually fill.
    let held_before = app.scroll.offset() > 0;
    let measure_rows = if held_before {
        view.saturating_sub(1).max(1)
    } else {
        view
    };
    if held_before {
        measure_transcript(app, &mut cache, width, measure_rows);
    } else {
        // A frame at the end measures nothing, so it must say so: the next held
        // frame takes its height baseline fresh rather than trusting the last
        // scroll's.
        app.scroll.following_frame();
    }
    let offset = app.scroll.offset();
    let indicator = offset > 0 && view > 1;
    let capacity = if indicator { view - 1 } else { view };
    let rows = if offset > 0 {
        held_rows(app, &mut cache, width, offset, capacity)
    } else {
        follow_rows(app, &mut cache, width, capacity)
    };
    cache.end_frame();
    app.render_cache = cache;
    let indicator = if offset > 0 && view > 1 {
        Some(indicator_line(app, offset, width))
    } else {
        None
    };
    app.pane.rows = rows.len();
    app.pane.width = width;
    app.pane.offset = offset;
    Pane { rows, indicator }
}

/// `count` conversation rows ending `below` rows above the last one, oldest
/// first, as the pane draws them; fewer when the conversation is shorter.
pub(crate) fn rows_ending_at(app: &App, width: u16, below: usize, count: usize) -> Vec<Line<'static>> {
    // Asked for by a selection, between frames: the rows are built for this call
    // alone and leave nothing behind.
    let mut cache = RenderCache::default();
    cache.begin_frame(&item_lines::Look::new(app, width));
    let rows = if below == 0 {
        follow_rows(app, &mut cache, width, count)
    } else {
        held_rows(app, &mut cache, width, below, count)
    };
    rows.to_vec()
}

/// The rows the pane shows, and the line that says it is not at the end.
pub(crate) struct Pane {
    pub(crate) rows: Rows,
    pub(crate) indicator: Option<Line<'static>>,
}

/// One block of the conversation, in the order the pane draws them.
enum Block<'a> {
    Item(&'a Item),
    Reasoning(&'a str),
    Answer(&'a str),
}

/// How many blocks the pane draws: the committed items, then the open buffers.
///
/// Reasoning being assembled sits above the answer it precedes, the same order
/// the model produced it in, and both sit below everything already committed.
fn block_count(items: usize, reasoning: Option<&str>, answer: Option<&str>) -> usize {
    items
        .saturating_add(usize::from(reasoning.is_some()))
        .saturating_add(usize::from(answer.is_some()))
}

/// One block by its place in the pane's order.
///
/// The committed items are read where they already are, so walking the
/// conversation as the pane draws it costs no per-frame copy of the item list;
/// the two open buffers follow them as the newest blocks.
fn block_at<'a>(
    items: &'a [Item],
    reasoning: Option<&'a str>,
    answer: Option<&'a str>,
    index: usize,
) -> Option<Block<'a>> {
    if let Some(item) = items.get(index) {
        return Some(Block::Item(item));
    }
    let mut slot = items.len();
    if let Some(text) = reasoning {
        if index == slot {
            return Some(Block::Reasoning(text));
        }
        slot += 1;
    }
    if let Some(text) = answer
        && index == slot
    {
        return Some(Block::Answer(text));
    }
    None
}

/// One block's lines, ready to be asked for the rows the pane shows.
///
/// The wrapped height is what the scrollback measures, so a block means the same
/// thing here and in `measure_transcript`. `first` is the oldest block, which has
/// nothing above it to be separated from.
///
/// A block is not wrapped here: the pane asks its source for the rows it draws,
/// and a tool call drawing its whole output answers with only the rows near the
/// end instead of a row for every line it kept.
fn block_source<'a>(
    block: &Block<'_>,
    look: &item_lines::Look<'_>,
    expand: Option<&tool_expand::Frame<'a>>,
    first: bool,
    frame: &notes::Frame<'_>,
    index: usize,
) -> wrap::Source<'a> {
    let mut source = match block {
        Block::Item(item) => item_lines::source(item, look, expand),
        Block::Reasoning(text) => wrap::Source::built(item_lines::reasoning(text, look, true)),
        Block::Answer(text) => wrap::Source::built(item_lines::open_answer(text, look)),
    };
    // The reader's note hangs under the message it describes, separated by one
    // blank row so it reads as a mark beside the conversation rather than as
    // more of it. It is part of the block, so the height this source reports
    // already includes it and a held view keeps its place.
    if let Some(text) = frame.at(index) {
        source.append(wrap::Indented::plain(Line::default()));
        source.append(item_lines::note(text, look));
    }
    // A turn starts one blank row below the previous one, so a new message is
    // not read as more of the answer above it; a tool card, an answer and its
    // reasoning get the same row, so a card's border never touches the text
    // or the card next to it, and a turn's footer stands apart from the answer.
    // A report (`/context`, `/session`) is a panel of its own and gets the row
    // too. Notices stay packed: a run of them reads as one list. It is a line of
    // the block, so a window that starts at the block's first row still counts it.
    let spaced = matches!(
        block,
        Block::Item(
            Item::User(_)
                | Item::Tool(_)
                | Item::Assistant(_)
                | Item::Reasoning(_)
                | Item::A2ui(_)
                | Item::TurnUsage(_)
                | Item::Context(_)
                | Item::Report(_)
        ) | Block::Answer(_)
            | Block::Reasoning(_)
    );
    if !first && spaced {
        source.prepend(wrap::Indented::plain(Line::default()));
    }
    source
}

/// Count the conversation's rows so a held view knows how far it may move.
///
/// The measurement is kept between frames: only items the last one never saw are
/// wrapped, so a view held during a long turn does not re-wrap the conversation.
/// The block still streaming is counted every frame, because it is the one block
/// whose height changes while the view is held.
fn measure_transcript(app: &mut App, cache: &mut RenderCache, width: u16, view: usize) {
    let items = app.transcript.items().len();
    let changed_from = app.transcript.take_changed_from();
    // Read before the fields are borrowed apart: a measurement draws a
    // running card with the same turning mark the frame does.
    let spin = app.spin();
    let App {
        scroll,
        transcript,
        theme,
        symbols,
        settings,
        bindings,
        notes: note_store,
        note_keys,
        session_id,
        language,
        ..
    } = app;
    let look = item_lines::Look {
        theme,
        symbols: *symbols,
        width,
        markdown: item_lines::markdown_enabled(settings),
        visual_blocks: item_lines::visual_blocks_enabled(settings),
        charts: item_lines::charts_enabled(settings),
        language: *language,
        spin,
    };
    // An open block is first only when nothing is drawn above it, and every
    // other open block carries the blank row `block_source` puts before it.
    let reasoning_first = items == 0;
    let answer_first = reasoning_first && transcript.open_reasoning().is_none();
    let open = [
        open_reasoning_rows(transcript.open_reasoning(), &look, reasoning_first),
        transcript
            .open_text()
            .map_or(0, |text| cache.answer_height(text, &look, answer_first)),
    ];
    // An expanded call is one row taller per row of its whole output, so the
    // height measured here has to know about the expansion: a view held above
    // the end counts this height, and a stale one would leave the offset short.
    let expand = tool_expand::Frame::new(transcript.expand_state(), bindings);
    let frame = notes::Frame::from_parts(note_store, session_id.as_deref(), transcript, note_keys);
    scroll.measure(width, items, changed_from, open, view, |index| {
        match transcript.items().get(index) {
            // Counted, not built: the rows of a block that stays off screen are not
            // made to measure it.
            Some(item) => {
                block_source(&Block::Item(item), &look, Some(&expand), index == 0, &frame, index).height(width)
            }
            None => 0,
        }
    });
}

/// Wrapped rows of the open reasoning, as the pane would draw it, with the blank
/// row before it unless it is the conversation's first block.
fn open_reasoning_rows(text: Option<&str>, look: &item_lines::Look<'_>, first: bool) -> usize {
    let gap = usize::from(!first);
    text.map_or(0, |text| {
        gap + wrap::Source::built(item_lines::reasoning(text, look, true)).height(look.width)
    })
}

/// What one frame draws its blocks with, gathered once.
struct Walk<'a> {
    look: item_lines::Look<'a>,
    expand: tool_expand::Frame<'a>,
    notes: notes::Frame<'a>,
    transcript: &'a Transcript,
    reasoning: Option<&'a str>,
    answer: Option<&'a str>,
}

impl<'a> Walk<'a> {
    fn new(app: &'a App, width: u16) -> Self {
        Self {
            look: item_lines::Look::new(app, width),
            expand: tool_expand::Frame::new(app.transcript.expand_state(), &app.bindings),
            notes: notes::Frame::new(app),
            transcript: &app.transcript,
            reasoning: app.transcript.open_reasoning(),
            answer: app.transcript.open_text(),
        }
    }

    /// How many blocks there are to draw.
    fn count(&self) -> usize {
        block_count(self.transcript.items().len(), self.reasoning, self.answer)
    }

    /// How many wrapped rows the block at `index` takes, without building them.
    fn height(&self, cache: &mut RenderCache, index: usize) -> usize {
        let items = self.transcript.items();
        let Some(block) = block_at(items, self.reasoning, self.answer, index) else {
            return 0;
        };
        let first = index == 0;
        match block {
            Block::Answer(text) if self.notes.at(index).is_none() => cache.answer_height(text, &self.look, first),
            _ => {
                block_source(&block, &self.look, Some(&self.expand), first, &self.notes, index).height(self.look.width)
            }
        }
    }

    /// The rows of the block at `index` that `want` names, pushed onto `out`
    /// with the newest rows first; how many rows that is.
    ///
    /// A committed block is asked of the cache, which builds it only when what
    /// decides its cells changed since the rows it holds were built. The two
    /// open buffers are the blocks that change as text arrives: the open answer
    /// keeps the rows of the lines no later text redraws, and the open reasoning
    /// is built for the frame.
    fn rows(&self, cache: &mut RenderCache, index: usize, want: wrap::FromEnd, out: &mut Vec<Part>) -> usize {
        let items = self.transcript.items();
        let Some(block) = block_at(items, self.reasoning, self.answer, index) else {
            return 0;
        };
        let first = index == 0;
        let note = self.notes.at(index);
        let build = || block_source(&block, &self.look, Some(&self.expand), first, &self.notes, index);
        match block {
            Block::Answer(text) if note.is_none() => cache.answer_rows(text, &self.look, first, want, out),
            Block::Item(item) => match self.transcript.stamp(index) {
                Some(revision) => {
                    let (tool, spin) = match item {
                        Item::Tool(call) => (
                            Some(ToolStamp::of(
                                &self.expand.retained(&call.call_id),
                                self.expand.hides_finished(),
                            )),
                            (call.state == ToolState::Running).then_some(self.look.spin),
                        ),
                        _ => (None, None),
                    };
                    let probe = Probe {
                        revision,
                        first,
                        note,
                        tool,
                        spin,
                    };
                    cache.item_rows(index, &probe, self.look.width, want, build, out)
                }
                None => RenderCache::fresh_rows(build().rows_from_end(self.look.width, want), out),
            },
            Block::Reasoning(_) | Block::Answer(_) => {
                RenderCache::fresh_rows(build().rows_from_end(self.look.width, want), out)
            }
        }
    }
}

/// The newest rows, following the end of the conversation.
fn follow_rows(app: &App, cache: &mut RenderCache, width: u16, capacity: usize) -> Rows {
    let walk = Walk::new(app, width);
    let mut parts: Vec<Part> = Vec::new();
    let mut taken = 0;
    for index in (0..walk.count()).rev() {
        if taken >= capacity {
            break;
        }
        // Only the rows this block contributes to the pane are built, and they
        // are built from the end: a block taller than the pane costs the pane's
        // rows, not its own.
        taken += walk.rows(cache, index, wrap::FromEnd::new(0, capacity - taken), &mut parts);
    }
    placeholder(app, Rows::from_newest_first(parts), width, capacity)
}

/// The rows a view held `offset` rows above the end shows.
///
/// Blocks below the view are skipped by their measured height, so the rows the
/// user scrolled past are not wrapped again. Only the block that holds the bottom
/// edge of the view is wrapped, and only for the rows above that edge.
fn held_rows(app: &App, cache: &mut RenderCache, width: u16, offset: usize, capacity: usize) -> Rows {
    let walk = Walk::new(app, width);
    let count = walk.count();
    let measured = block_heights(app);
    // A measurement taken before the block list changed says nothing about this
    // one, so it is dropped rather than read against the wrong block.
    let heights = (measured.len() == count).then_some(&measured);
    let mut parts: Vec<Part> = Vec::new();
    let mut taken = 0;
    let mut below = offset;
    for index in (0..count).rev() {
        // Wholly below the view: skip the block and subtract its wrapped height
        // before descending into the block that actually crosses the bottom edge.
        if below > 0 {
            let height = heights
                .and_then(|heights| heights.get(index))
                .unwrap_or_else(|| walk.height(cache, index));
            if below >= height {
                below -= height;
                continue;
            }
        }
        if taken >= capacity {
            break;
        }
        // The rows below the view's bottom edge are counted and dropped; what
        // is built is the window above them that the pane fills with.
        taken += walk.rows(cache, index, wrap::FromEnd::new(below, capacity - taken), &mut parts);
        below = 0;
    }
    Rows::from_newest_first(parts)
}

/// The measured height of every block, in the order the pane draws them.
///
/// The committed items come from the scrollback's tally and are read where they
/// already are, so a held frame does not copy the whole list of counted heights
/// on every step; the two open buffers are blocks only while they are being
/// streamed, and their slots are read after the committed ones so the list stays
/// aligned with [`block_at`].
struct BlockHeights<'a> {
    /// Wrapped rows of each committed item, as the scrollback last counted them.
    items: &'a [usize],
    /// Wrapped rows of the open reasoning block and the open answer.
    open: [usize; 2],
    /// Whether the reasoning buffer is a block of its own.
    reasoning: bool,
    /// Whether the answer buffer is a block of its own.
    answer: bool,
}

impl BlockHeights<'_> {
    /// How many blocks have a measured height.
    fn len(&self) -> usize {
        self.items
            .len()
            .saturating_add(usize::from(self.reasoning))
            .saturating_add(usize::from(self.answer))
    }

    /// The height of the block at `index`, or `None` when this list does not
    /// describe it.
    fn get(&self, index: usize) -> Option<usize> {
        if let Some(height) = self.items.get(index) {
            return Some(*height);
        }
        let mut slot = self.items.len();
        if self.reasoning {
            if index == slot {
                return Some(self.open[0]);
            }
            slot += 1;
        }
        if self.answer && index == slot {
            return Some(self.open[1]);
        }
        None
    }
}

/// The measured height of every block the scrollback knows about.
fn block_heights(app: &App) -> BlockHeights<'_> {
    BlockHeights {
        items: app.scroll.heights().unwrap_or(&[]),
        open: app.scroll.open_heights(),
        reasoning: app.transcript.open_reasoning().is_some(),
        answer: app.transcript.open_text().is_some(),
    }
}

/// The chip a held view keeps in the pane's bottom row, against its right edge:
/// how many rows lie below, in the accent colour on the panel face, and the
/// warning colour for the words that say new output arrived.
fn indicator_line(app: &App, below: usize, width: u16) -> Line<'static> {
    use crate::i18n::{self, UiKey};
    let lang = app.language;
    let counted = if below == 1 {
        i18n::ui(lang, UiKey::ScrollRowSingular).to_string()
    } else {
        i18n::ui(lang, UiKey::ScrollRowPlural).replace("{n}", &below.to_string())
    };
    let below_word = i18n::ui(lang, UiKey::ScrollBelow);
    let theme = &app.theme;
    let face = theme
        .depth
        .has_backgrounds()
        .then_some(theme.surface.surface)
        .filter(|color| *color != ratatui::style::Color::Reset);
    let on_face = |style: Style| face.map_or(style, |color| style.bg(color));
    let accent = on_face(Style::default().fg(theme.core.accent));
    let mut spans = vec![Span::styled(
        format!(" {} {counted} {below_word}", app.symbols.more_below),
        accent,
    )];
    if app.scroll.has_fresh_output() {
        let warning = on_face(Style::default().fg(theme.core.warning));
        spans.push(Span::styled(
            format!(" {} {}", app.symbols.separator, i18n::ui(lang, UiKey::ScrollNewOutput)),
            warning,
        ));
    }
    spans.push(Span::styled(" ", accent));
    item_lines::right_aligned(spans, usize::from(width), Style::default(), app.symbols.ellipsis)
}

/// What an empty transcript says instead of nothing: the start screen.
fn placeholder(app: &App, rows: Rows, width: u16, height: usize) -> Rows {
    // A conversation whose only rows are hidden tool calls still has content:
    // asking the reader to send a message would misread what is on screen.
    if !rows.is_empty() || !app.transcript.items().is_empty() {
        return rows;
    }
    Rows::from_lines(welcome::rows(app, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let (_sender, receiver) = std::sync::mpsc::channel();
        App::new("test socket".to_string(), receiver)
    }

    fn plain(line: &Line<'_>) -> String {
        line.spans.iter().map(|span| span.content.as_ref()).collect()
    }

    #[test]
    fn an_empty_conversation_shows_the_start_screen() {
        let mut app = app();
        let pane = transcript_pane(&mut app, 80, 24);
        let text: Vec<String> = pane.rows.iter().map(plain).collect();
        assert!(
            text.iter().any(|row| row.contains("Send a message to start")),
            "{text:?}"
        );
        assert!(text.iter().any(|row| row.contains("◆ horon v")), "{text:?}");
        assert!(pane.indicator.is_none());
    }

    #[test]
    fn a_conversation_with_a_message_no_longer_shows_the_start_screen() {
        let mut app = app();
        app.transcript.push_user("hi");
        let pane = transcript_pane(&mut app, 80, 24);
        let text: Vec<String> = pane.rows.iter().map(plain).collect();
        assert!(
            text.iter().all(|row| !row.contains("Send a message to start")),
            "{text:?}"
        );
        assert!(text.iter().any(|row| row.starts_with("▌ hi")), "{text:?}");
    }

    #[test]
    fn a_held_view_ends_in_a_right_aligned_chip_that_names_new_output() {
        let mut app = app();
        for index in 0..40 {
            app.transcript.push_notice(format!("line {index}"));
        }
        transcript_pane(&mut app, 60, 10);
        app.scroll.up(5);
        let held = transcript_pane(&mut app, 60, 10);
        let chip = held.indicator.expect("a held view has an indicator");
        let text = plain(&chip);
        assert_eq!(wrap::drawn_width(&text), 60);
        assert!(text.starts_with("   "), "{text:?}");
        assert!(text.trim().starts_with("↓ 5 rows below"), "{text:?}");
        assert!(!text.contains("new output"));

        app.transcript.push_notice("more");
        let fresh = plain(&transcript_pane(&mut app, 60, 10).indicator.expect("still held"));
        assert!(fresh.contains("new output"), "{fresh:?}");
        let warning = app.theme.core.warning;
        let chip = transcript_pane(&mut app, 60, 10).indicator.expect("still held");
        let words = chip.spans.iter().find(|span| span.content.contains("new output"));
        assert!(words.is_none_or(|span| span.style.fg == Some(warning)));
    }

    #[test]
    fn a_streaming_thought_and_its_finished_form_take_the_same_rows() {
        let mut app = app();
        app.transcript.push_user("q");
        app.transcript.set_show_reasoning(true);
        app.transcript.reasoning_delta("one\ntwo");
        let streaming = transcript_pane(&mut app, 40, 12).rows;
        app.transcript.reasoning_done();
        let finished = transcript_pane(&mut app, 40, 12).rows;
        assert!(
            streaming.iter().any(|row| plain(row).starts_with("⠋ thinking")),
            "{:?}",
            streaming.iter().map(plain).collect::<Vec<_>>()
        );
        assert!(finished.iter().any(|row| plain(row).starts_with("◇ thinking")));
        assert_eq!(streaming.len(), finished.len());
    }
}

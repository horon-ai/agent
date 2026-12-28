//! A small Markdown renderer for assistant text.
//!
//! A model writes its answers in Markdown, and a terminal that shows the source
//! makes the reader parse `**` and `## ` themselves. This module turns the marks
//! a model actually emits into lines of styled spans: headings, bold, italic,
//! inline code, lists, block quotes, fenced code and horizontal rules.
//!
//! Anything it does not claim stays as typed. A diagram or image kind it cannot
//! draw is shown as the characters the model wrote, and dropping the text
//! instead would lose what the model said, which is worse than showing the
//! source it wrote.
//!
//! The one visual block the renderer draws is a `diagram` fence whose body is a
//! single `label -> label` flow, and only when the labels are inside the limits
//! in [`crate::visual_blocks`] and the row fits the pane. Anything else — a
//! malformed flow, another diagram language, an image, an embedded page, a
//! flow past a limit — stays as its source. Nothing in that path reads a URL,
//! runs a command or draws from anything but the text already in the message.
//!
//! The message on screen is often still arriving, so the renderer has to cope
//! with half a construct: a fence with no end, a `**` with no partner. Those are
//! drawn as the characters they are, never swallowed and never carried into the
//! next item, and no input may panic here.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::look;
use crate::syntax::{Highlighter, Lang};
use crate::theme::{Symbols, Theme};
use crate::visual_blocks::{self, Ink};
use crate::wrap::{self, Indented};

/// How deep emphasis may nest before the rest of the line is drawn plainly.
///
/// A run of markers long enough to nest past this would otherwise recurse once
/// per pair, and the input is model output of whatever shape it happens to be.
const MAX_NESTING: usize = 8;

/// Columns a tab advances inside a code block.
const TAB: usize = 4;

/// Columns one level of list nesting adds before its marker.
const NEST_COLUMNS: usize = 2;

/// The deepest list nesting drawn, so a deep list cannot push its text away.
const MAX_NEST: usize = 6;

/// Columns a row keeps for text beside an indented marker.
const MIN_TEXT_COLUMNS: usize = 3;

/// The styles and marks one message is drawn with.
pub(crate) struct Palette {
    /// Text outside any mark.
    text: Style,
    /// Text between backticks.
    code: Style,
    /// A first-level heading's text; the rule row under it is `dim`.
    h1: Style,
    /// A second-level heading's text.
    h2: Style,
    /// A third-level and deeper heading's text.
    h3: Style,
    /// A link's text.
    link: Style,
    /// The address after a link whose text differs from it.
    url: Style,
    /// The bullet before an unordered list item.
    bullet: Style,
    /// The number before an ordered list item.
    number: Style,
    /// A task whose box is ticked.
    check_on: Style,
    /// A task whose box is empty.
    check_off: Style,
    /// A fence's language row and anything else that is only a label.
    muted: Style,
    /// A quote bar, a rule, a code block's rail: decorative lines.
    dim: Style,
    /// The text of a block quote.
    quote: Style,
    /// The base style of a code block's text, under the syntax colours.
    block: Style,
    /// The thin rail and raised face every row of a code block sits between.
    block_sides: wrap::Sides,
    /// The glyphs the marks are drawn with.
    symbols: Symbols,
}

impl Palette {
    /// The palette a theme and a glyph set give.
    pub(crate) fn new(theme: &Theme, symbols: Symbols) -> Self {
        let heading = Style::default().fg(theme.surface.heading).add_modifier(Modifier::BOLD);
        let dim = Style::default().fg(theme.surface.dim);
        let face = theme
            .depth
            .has_backgrounds()
            .then_some(theme.surface.surface_raised)
            .filter(|color| *color != Color::Reset);
        Self {
            text: Style::default().fg(theme.transcript.assistant_text),
            code: Style::default().fg(theme.surface.code),
            h1: heading,
            h2: heading,
            h3: Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD),
            link: Style::default()
                .fg(theme.surface.link)
                .add_modifier(Modifier::UNDERLINED),
            url: Style::default().fg(theme.core.muted),
            bullet: Style::default().fg(theme.core.accent),
            number: Style::default().fg(theme.core.muted),
            check_on: Style::default().fg(theme.core.success),
            check_off: Style::default().fg(theme.core.muted),
            muted: Style::default().fg(theme.core.muted),
            dim,
            quote: Style::default().fg(theme.core.muted).add_modifier(Modifier::ITALIC),
            block: Style::default().fg(theme.transcript.assistant_text),
            block_sides: look::thin_rail_sides(&symbols, dim, face),
            symbols,
        }
    }
}

/// What the renderer may draw beside the plain marks.
///
/// The settings screen can turn a whole kind of drawing off, and the transcript
/// then has to measure and draw the same text as the source it wrote, so the
/// choice travels with the render call instead of being cached in a renderer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Options {
    /// Draw supported visual blocks (`diagram` and `chart` fences) when inside limits.
    pub(crate) visual_blocks: bool,
    /// Draw charts under numeric Markdown tables and inside `chart` fences.
    pub(crate) charts: bool,
    /// Whether `text` is an open streaming buffer whose final lines may still grow.
    pub(crate) streaming: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            visual_blocks: true,
            charts: true,
            streaming: false,
        }
    }
}

/// Render `text` as lines, drawing what `options` allows.
///
/// `width` is the pane width the block is drawn at: a horizontal rule spans it
/// rather than carrying its own fixed length, and a diagram wider than it stays
/// as the source the model wrote.
pub(crate) fn render(text: &str, theme: &Theme, symbols: Symbols, width: u16, options: Options) -> Vec<Indented> {
    render_settling(text, theme, symbols, width, options).lines
}

/// What [`render_settling`] drew, and how much of it no later text can change.
pub(crate) struct Rendered {
    /// Every line of the text.
    pub(crate) lines: Vec<Indented>,
    /// Bytes at the start of the text, ending after a line break, such that the
    /// lines they made are the first [`Self::settled_lines`] of `lines` however
    /// much text follows: rendering `text[settled_bytes..]` alone draws the
    /// rest. Zero while the first block is still open.
    pub(crate) settled_bytes: usize,
    /// How many of `lines` those bytes made.
    pub(crate) settled_lines: usize,
}

/// [`render`], also naming the part of the text a longer text cannot redraw.
///
/// The renderer reads one line at a time and carries only an open fence and the
/// buffered rows of a table, so once a line has left both empty the lines before
/// it are final: nothing after it is read against them. A streaming answer keeps
/// that part and renders only what came after it.
pub(crate) fn render_settling(text: &str, theme: &Theme, symbols: Symbols, width: u16, options: Options) -> Rendered {
    let palette = Palette::new(theme, symbols);
    let mut rows: Vec<Indented> = Vec::new();
    let mut settled = (0usize, 0usize);
    let mut fence: Option<Fence<'_>> = None;
    let mut table_buf: Vec<(usize, &str)> = Vec::new();
    let tctx = TableCtx {
        theme,
        symbols,
        palette: &palette,
        width,
        options,
    };
    let mut lines = text.lines().peekable();
    while let Some(raw) = lines.next() {
        // Everything before this line is read, and a line follows a break. With
        // no fence open and no table buffered nothing before it is read again.
        if fence.is_none() && table_buf.is_empty() {
            settled = (raw.as_ptr().addr() - text.as_ptr().addr(), rows.len());
        }
        // An opening fence that is the last line of a message with no newline
        // after it may still be growing, so nothing is drawn for it yet: a
        // half-received ` ```ru ` must not flash a label that then changes.
        let complete = lines.peek().is_some() || text.ends_with('\n');
        let line = raw.trim_end();
        if let Some(Fence::Quoted { depth, .. }) = &fence
            && unquoted(line, *depth).is_none()
        {
            // The quote ended, and its block with it.
            fence = None;
        }
        if let Some(open) = fence.take() {
            match open {
                Fence::Quoted {
                    marker,
                    depth,
                    indent,
                    mut highlighter,
                } => {
                    let code = unquoted(line, depth).unwrap_or(line);
                    if !closes_fence(code, marker) {
                        let (mut spans, hang) = quote_bars(depth, width, &palette);
                        let code = expand_tabs(dedent(code, indent));
                        spans.extend(highlighter.line(&code, theme, palette.block));
                        rows.push(Indented::new(Line::from(spans), hang));
                        fence = Some(Fence::Quoted {
                            marker,
                            depth,
                            indent,
                            highlighter,
                        });
                    }
                }
                Fence::Code {
                    marker,
                    indent,
                    mut highlighter,
                } => {
                    if !closes_fence(line, marker) {
                        // Inside a fence the text is code as typed, marks and all.
                        rows.push(code_line(dedent(line, indent), &mut highlighter, theme, &palette));
                        fence = Some(Fence::Code {
                            marker,
                            indent,
                            highlighter,
                        });
                    }
                }
                Fence::Diagram(mut diagram) => {
                    if closes_fence(line, diagram.marker) {
                        rows.extend(diagram_rows(diagram, theme, &palette, width, options));
                    } else {
                        diagram.body.push(dedent(line, diagram.indent));
                        fence = Some(Fence::Diagram(diagram));
                    }
                }
                Fence::Chart(mut chart) => {
                    if closes_fence(line, chart.marker) {
                        rows.extend(chart_rows(chart, theme, symbols, &palette, width, options));
                    } else {
                        chart.body.push(dedent(line, chart.indent));
                        fence = Some(Fence::Chart(chart));
                    }
                }
            }
            continue;
        }
        let (indent, body) = leading(line);
        if body.is_empty() {
            flush_table(&mut table_buf, true, &tctx, &mut rows);
            rows.push(Indented::plain(Line::default()));
            continue;
        }
        if let Some((opened, info)) = fence_info(body) {
            flush_table(&mut table_buf, true, &tctx, &mut rows);
            match info.split_whitespace().next() {
                Some(DIAGRAM_TAG) => {
                    // The diagram waits for its closing fence so a half-received
                    // flow is never drawn as a shorter one; until then it is source.
                    fence = Some(Fence::Diagram(Diagram {
                        marker: opened,
                        indent,
                        label: complete,
                        body: Vec::new(),
                    }));
                }
                Some(CHART_TAG) => {
                    fence = Some(Fence::Chart(Diagram {
                        marker: opened,
                        indent,
                        label: complete,
                        body: Vec::new(),
                    }));
                }
                tag => {
                    fence = Some(Fence::Code {
                        marker: opened,
                        indent,
                        highlighter: Highlighter::new(Lang::from_info(info)),
                    });
                    if complete && let Some(label) = tag {
                        rows.push(fence_label(label, &palette));
                    }
                }
            }
            continue;
        }
        if let Some((level, text)) = heading(body) {
            flush_table(&mut table_buf, true, &tctx, &mut rows);
            let style = match level {
                1 => palette.h1,
                2 => palette.h2,
                _ => palette.h3,
            };
            rows.push(with_indent(indent, inline(text, style, &palette, 0)));
            if level == 1 {
                rows.push(rule(&palette, width));
            }
            continue;
        }
        if is_rule(body) {
            flush_table(&mut table_buf, true, &tctx, &mut rows);
            rows.push(rule(&palette, width));
            continue;
        }
        if let Some((depth, text)) = quote(body) {
            flush_table(&mut table_buf, true, &tctx, &mut rows);
            let (inner, start) = leading(text);
            let Some((marker, info)) = fence_info(start) else {
                rows.push(quote_line(depth, text, width, &palette));
                continue;
            };
            if complete && let Some(label) = info.split_whitespace().next() {
                let (mut spans, hang) = quote_bars(depth, width, &palette);
                spans.push(Span::styled(label.to_string(), palette.muted));
                rows.push(Indented::new(Line::from(spans), hang));
            }
            fence = Some(Fence::Quoted {
                marker,
                depth,
                indent: inner,
                highlighter: Highlighter::new(Lang::from_info(info)),
            });
            continue;
        }
        if let Some((marker, text)) = list_marker(body) {
            flush_table(&mut table_buf, true, &tctx, &mut rows);
            let mut parts = split_breaks(text).into_iter();
            let item = list_line(marker, parts.next().unwrap_or(""), indent, width, &palette);
            let hang = item.indent();
            rows.push(item);
            rows.extend(parts.map(|part| with_indent(hang, inline(part, palette.text, &palette, 0))));
            continue;
        }
        if body.contains('|') {
            table_buf.push((indent, body));
            continue;
        }
        flush_table(&mut table_buf, true, &tctx, &mut rows);
        // Syntax the renderer does not claim stays as typed.
        for part in split_breaks(body) {
            rows.push(with_indent(indent, inline(part, palette.text, &palette, 0)));
        }
    }
    // Every line before the last was read to its break; the last one is whole
    // only when the text ends with one, and a half-received line may still grow.
    if fence.is_none() && table_buf.is_empty() && text.ends_with('\n') {
        settled = (text.len(), rows.len());
    }
    if !table_buf.is_empty() {
        let settled = !options.streaming || ends_with_blank_line(text);
        flush_table(&mut table_buf, settled, &tctx, &mut rows);
    }
    // A visual fence that never closed is still growing, so its body is drawn
    // as the source it was rather than as a block that could still change.
    match fence {
        Some(Fence::Diagram(diagram)) => rows.extend(fence_source(DIAGRAM_TAG, diagram, theme, &palette)),
        Some(Fence::Chart(chart)) => rows.extend(fence_source(CHART_TAG, chart, theme, &palette)),
        _ => {}
    }
    Rendered {
        lines: rows,
        settled_bytes: settled.0,
        settled_lines: settled.1,
    }
}

/// The info-string word that opens a diagram fence.
const DIAGRAM_TAG: &str = "diagram";

/// The info-string word that opens a chart fence.
const CHART_TAG: &str = "chart";

/// One open fence, as the lines after it are collected.
enum Fence<'a> {
    /// A fenced code block, drawn as typed and coloured by its language.
    Code {
        marker: &'a str,
        /// Columns the opening line was indented by, which are not the code's.
        indent: usize,
        /// The lexer, which carries an open block comment from row to row.
        highlighter: Highlighter,
    },
    /// A fenced code block inside a quote, drawn behind the quote's bars.
    Quoted {
        marker: &'a str,
        depth: usize,
        /// Columns the opening line was indented by inside the quote.
        indent: usize,
        highlighter: Highlighter,
    },
    /// A diagram fence, held until its closing fence names the whole body.
    Diagram(Diagram<'a>),
    /// A chart fence, held until its closing fence names the whole body.
    Chart(Diagram<'a>),
}

/// One visual fence's body and how its opening line was drawn.
struct Diagram<'a> {
    /// The fence marker that opened it.
    marker: &'a str,
    /// Columns the opening line was indented by, which are not the body's.
    indent: usize,
    /// Whether the opening line was complete enough to carry a label row.
    label: bool,
    /// The body lines, as written.
    body: Vec<&'a str>,
}

/// The rows of a diagram fence, drawn as a flow or as the source it was.
fn diagram_rows(diagram: Diagram<'_>, theme: &Theme, palette: &Palette, width: u16, options: Options) -> Vec<Indented> {
    if options.visual_blocks
        && let Some(rows) = visual_blocks::flow(
            &diagram.body,
            width,
            Ink {
                node: palette.h2,
                arrow: palette.muted,
            },
        )
    {
        return rows;
    }
    fence_source(DIAGRAM_TAG, diagram, theme, palette)
}

/// The rows of a chart fence, drawn as a chart or as the source it was.
fn chart_rows(
    chart: Diagram<'_>,
    theme: &Theme,
    symbols: Symbols,
    palette: &Palette,
    width: u16,
    options: Options,
) -> Vec<Indented> {
    if options.visual_blocks
        && options.charts
        && let Some(rows) = crate::chart::render_fence_chart(&chart.body, theme, symbols, width)
    {
        return rows;
    }
    fence_source(CHART_TAG, chart, theme, palette)
}

/// The rows of a visual fence that falls back to code.
///
/// The label row and the indented body are exactly what a fenced code block
/// draws, so a malformed or oversized block loses none of its text.
fn fence_source(tag: &str, block: Diagram<'_>, theme: &Theme, palette: &Palette) -> Vec<Indented> {
    let mut rows = Vec::with_capacity(block.body.len() + 1);
    if block.label {
        rows.push(fence_label(tag, palette));
    }
    // The body of a visual fence that fell back is source, not a language the
    // lexer has a table for.
    let mut highlighter = Highlighter::new(Lang::Other);
    for line in block.body {
        rows.push(code_line(line, &mut highlighter, theme, palette));
    }
    rows
}

struct TableCtx<'a> {
    theme: &'a Theme,
    symbols: Symbols,
    palette: &'a Palette,
    width: u16,
    options: Options,
}

/// Flush buffered pipe-bearing lines as an aligned GFM table (plus optional chart)
/// when `settled` and valid, or as ordinary inline paragraphs otherwise.
fn flush_table(buf: &mut Vec<(usize, &str)>, settled: bool, ctx: &TableCtx<'_>, rows: &mut Vec<Indented>) {
    if buf.is_empty() {
        return;
    }
    if settled {
        let raw_lines: Vec<&str> = buf.iter().map(|(_, body)| *body).collect();
        if let Some(parsed) = crate::chart::parse_table(&raw_lines) {
            let rendered = crate::chart::render_table_rows(&parsed, ctx.theme, ctx.symbols, ctx.width);
            if !rendered.is_empty() {
                rows.extend(rendered);
                if ctx.options.charts
                    && let Some(spec) = crate::chart::plan_table_chart(&parsed)
                    && let Some(chart_out) = crate::chart::render_chart(&spec, ctx.theme, ctx.symbols, ctx.width)
                {
                    rows.push(Indented::plain(Line::default()));
                    rows.extend(chart_out);
                }
                buf.clear();
                return;
            }
        }
    }
    for (indent, body) in buf.drain(..) {
        rows.push(with_indent(indent, inline(body, ctx.palette.text, ctx.palette, 0)));
    }
}

fn ends_with_blank_line(text: &str) -> bool {
    text.ends_with("\n\n") || text.ends_with("\r\n\r\n")
}

/// The indentation of a line in columns, and the line without it.
///
/// A tab is a level of its own, which is what an indented list written with tabs
/// means: one tab is the same nesting as two spaces.
fn leading(line: &str) -> (usize, &str) {
    let mut columns = 0;
    let mut end = 0;
    for character in line.chars() {
        match character {
            ' ' => columns += 1,
            '\t' => columns += 2,
            _ => break,
        }
        end += character.len_utf8();
    }
    (columns, &line[end..])
}

/// `line` without the blanks a fence's own indentation put in front of it.
///
/// A block inside a list is written under the item's text, so every line of it
/// starts with the same blanks as its fence. A line with fewer loses only what
/// it has.
fn dedent(line: &str, indent: usize) -> &str {
    let mut columns = 0;
    for (at, character) in line.char_indices() {
        columns += match character {
            _ if columns >= indent => return &line[at..],
            ' ' => 1,
            '\t' => 2,
            _ => return &line[at..],
        };
    }
    ""
}

/// The parts of `text` between its `<br>` tags, leaving code spans whole.
///
/// A table cell has no other way to hold two lines, so models write the tag
/// there. A tag at the very end breaks nothing and is dropped.
fn split_breaks(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut at) = (0, 0);
    while let Some(found) = text[at..].find(['`', '<']) {
        at += found;
        let rest = &text[at..];
        if rest.starts_with('`') {
            let ticks = rest.bytes().take_while(|&byte| byte == b'`').count();
            let after = &rest[ticks..];
            at = text.len() - close_code_span(after, ticks).map_or(after, |(_, close)| close).len();
            continue;
        }
        let tag = ["<br>", "<br/>", "<br />"]
            .into_iter()
            .find(|tag| rest.get(..tag.len()).is_some_and(|head| head.eq_ignore_ascii_case(tag)));
        match tag {
            Some(tag) => {
                parts.push(text[start..at].trim_end());
                at += tag.len();
                start = at + (text[at..].len() - text[at..].trim_start().len());
                at = start;
            }
            None => at += 1,
        }
    }
    if start < text.len() || parts.is_empty() {
        parts.push(&text[start..]);
    }
    parts
}

/// A table cell's Markdown as styled lines, one per part between `<br>` tags.
pub(crate) fn cell_lines(raw: &str, style: Style, palette: &Palette) -> Vec<Line<'static>> {
    split_breaks(raw)
        .into_iter()
        .map(|part| Line::from(inline(part, style, palette, 0)))
        .collect()
}

/// The fence marker this line opens a code block with, and its info string.
///
/// The info string is the language the block was tagged with; the renderer draws
/// its first word as a label and otherwise leaves the tag alone.
fn fence_info(line: &str) -> Option<(&str, &str)> {
    let first = line.as_bytes().first().copied()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let run = line.bytes().take_while(|&byte| byte == first).count();
    if run < 3 {
        return None;
    }
    let info = line[run..].trim();
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((&line[..run], info))
}

/// The row naming a fenced block's language, above its code.
///
/// A fence with no info string draws nothing in its place: an empty row would
/// separate the block from the text around it for no reason.
fn fence_label(label: &str, palette: &Palette) -> Indented {
    let spans = vec![Span::styled(label.to_string(), palette.muted)];
    Indented::boxed(Line::from(spans), 0, palette.block_sides)
}

/// Whether this line ends a block opened with `marker`.
///
/// A closing fence is at least as long as the opening one and holds nothing but
/// its own character, which is what keeps a lone ` ``` ` inside code from
/// ending the block around it.
fn closes_fence(line: &str, marker: &str) -> bool {
    let character = marker.chars().next().unwrap_or('`');
    let trimmed = line.trim();
    trimmed.chars().count() >= marker.len() && trimmed.chars().all(|found| found == character)
}

/// The level and text of a heading line, without its marks.
fn heading(line: &str) -> Option<(usize, &str)> {
    let hashes = line.chars().take_while(|found| *found == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = line.get(hashes..)?;
    // `#tag` is a word, not a heading: Markdown wants the space.
    let text = rest.strip_prefix(' ')?;
    Some((hashes, text.trim_end()))
}

/// Whether the line is a thematic break rather than text.
fn is_rule(line: &str) -> bool {
    let mut marker = None;
    let mut count = 0usize;
    for found in line.chars() {
        if found.is_whitespace() {
            continue;
        }
        if !matches!(found, '-' | '*' | '_') {
            return false;
        }
        match marker {
            None => marker = Some(found),
            Some(first) if first != found => return false,
            _ => {}
        }
        count += 1;
    }
    count >= 3
}

/// The nesting depth and text of a block quote line.
fn quote(line: &str) -> Option<(usize, &str)> {
    if !line.starts_with('>') {
        return None;
    }
    let mut depth = 0;
    let mut rest = line;
    while let Some(stripped) = rest.strip_prefix('>') {
        depth += 1;
        rest = stripped.strip_prefix(' ').unwrap_or(stripped);
    }
    Some((depth, rest))
}

/// The text of a quote line behind exactly `depth` marks, or `None` where the
/// line has fewer: a mark past those belongs to the code it quotes.
fn unquoted(line: &str, depth: usize) -> Option<&str> {
    let mut rest = line.trim_start();
    for _ in 0..depth {
        let stripped = rest.strip_prefix('>')?;
        rest = stripped.strip_prefix(' ').unwrap_or(stripped);
    }
    Some(rest)
}

/// The kind of a `[!NOTE]` line, which titles the quote it opens.
fn alert(text: &str) -> Option<&'static str> {
    let kind = text.trim().strip_prefix("[!")?.strip_suffix(']')?;
    ["Note", "Tip", "Important", "Warning", "Caution"]
        .into_iter()
        .find(|title| title.eq_ignore_ascii_case(kind))
}

/// The mark a list item starts with, kept as the writer wrote it.
enum Marker {
    /// An unordered item, drawn with the glyph set's bullet.
    Bullet,
    /// A task item, drawn with the glyph set's ticked or empty box.
    Task(bool),
    /// An ordered item, drawn with its own number and delimiter.
    Number(String),
}

/// The marker and text of a list item line.
fn list_marker(line: &str) -> Option<(Marker, &str)> {
    let digit_len = line.bytes().take_while(u8::is_ascii_digit).count();
    if digit_len > 0 {
        let rest = line.get(digit_len..)?;
        for delimiter in ['.', ')'] {
            if let Some(text) = rest.strip_prefix(delimiter).and_then(|after| after.strip_prefix(' ')) {
                return Some((Marker::Number(format!("{}{delimiter}", &line[..digit_len])), text));
            }
        }
    }
    for bullet in ['-', '*', '+'] {
        if let Some(text) = line.strip_prefix(bullet).and_then(|after| after.strip_prefix(' ')) {
            if let Some((checked, task)) = task(text) {
                return Some((Marker::Task(checked), task));
            }
            return Some((Marker::Bullet, text));
        }
    }
    None
}

/// Whether an unordered item's text opens with a box (`[ ]`, `[x]`), and the
/// text after it.
fn task(text: &str) -> Option<(bool, &str)> {
    let rest = text.strip_prefix('[')?;
    let mark = rest.chars().next()?;
    let after = rest.get(mark.len_utf8()..)?.strip_prefix("] ")?;
    match mark {
        ' ' => Some((false, after)),
        'x' | 'X' => Some((true, after)),
        _ => None,
    }
}

/// One row of a code block: tabs expanded, coloured by the language, marks in
/// the text left alone, on the block's rail and raised face.
fn code_line(line: &str, highlighter: &mut Highlighter, theme: &Theme, palette: &Palette) -> Indented {
    let mut spans = highlighter.line(&expand_tabs(line), theme, palette.block);
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), palette.block));
    }
    Indented::boxed(Line::from(spans), 0, palette.block_sides)
}

/// Replace each tab with the spaces that keep the next character on its stop.
///
/// The wrapper counts cells, and a tab has no cell width of its own, so an
/// unexpanded tab would make the row wider than the pane it was measured for.
fn expand_tabs(line: &str) -> String {
    if !line.contains('\t') {
        return line.to_string();
    }
    const TAB_SPACES: &str = "    ";
    let mut expanded = String::with_capacity(line.len());
    let mut column = 0usize;
    for (character, cells) in crate::columns::columns(line) {
        if character == '\t' {
            let pad = TAB - column % TAB;
            expanded.push_str(&TAB_SPACES[..pad]);
            column += pad;
        } else {
            expanded.push(character);
            column += cells;
        }
    }
    expanded
}

/// A horizontal rule, drawn across the pane.
fn rule(palette: &Palette, width: u16) -> Indented {
    let columns = usize::from(width).max(1);
    let glyph = UnicodeWidthStr::width(palette.symbols.rule).max(1);
    Indented::plain(Line::from(Span::styled(
        palette.symbols.rule.repeat(columns / glyph),
        palette.dim,
    )))
}

/// The thin bars in front of a quote's row, one per level of nesting, and the
/// columns they take.
///
/// Nesting is capped both by [`MAX_NEST`] and by the pane width (leaving at
/// least [`MIN_TEXT_COLUMNS`] for the quoted text) so deeply nested quotes
/// never crush text out of a narrow pane.
fn quote_bars(depth: usize, width: u16, palette: &Palette) -> (Vec<Span<'static>>, usize) {
    let bar = format!("{} ", palette.symbols.rail_thin);
    let bar_width = UnicodeWidthStr::width(bar.as_str()).max(1);
    let room = usize::from(width).saturating_sub(MIN_TEXT_COLUMNS);
    let max_by_width = (room / bar_width).max(1);
    let drawn_depth = depth.clamp(1, MAX_NEST).min(max_by_width);
    let bars = vec![Span::styled(bar, palette.dim); drawn_depth];
    (bars, drawn_depth * bar_width)
}

/// One row of a block quote.
fn quote_line(depth: usize, text: &str, width: u16, palette: &Palette) -> Indented {
    let (mut spans, mut hang) = quote_bars(depth, width, palette);
    let title = palette.quote.add_modifier(Modifier::BOLD);
    if let Some(kind) = alert(text) {
        spans.push(Span::styled(kind, title));
        return Indented::new(Line::from(spans), hang);
    }
    let (indent, body) = leading(text);
    if let Some((marker, item)) = list_marker(body) {
        let (mark, mark_style) = list_mark(marker, palette);
        let pad = (indent / NEST_COLUMNS).min(MAX_NEST) * NEST_COLUMNS;
        let mark_width = pad + UnicodeWidthStr::width(mark.as_str());
        if hang + mark_width + MIN_TEXT_COLUMNS <= usize::from(width) {
            if pad > 0 {
                spans.push(wrap::padding(pad));
            }
            spans.push(Span::styled(mark, mark_style));
            spans.extend(inline(item, palette.quote, palette, 0));
            hang += mark_width;
            return Indented::new(Line::from(spans), hang);
        }
    }
    match heading(body) {
        Some((_, text)) => spans.extend(inline(text, title, palette, 0)),
        None => spans.extend(inline(text, palette.quote, palette, 0)),
    }
    Indented::new(Line::from(spans), hang)
}

/// The glyph a list item is drawn with, a blank after it, and its style.
fn list_mark(marker: Marker, palette: &Palette) -> (String, Style) {
    match marker {
        Marker::Bullet => (format!("{} ", palette.symbols.bullet), palette.bullet),
        Marker::Number(number) => (format!("{number} "), palette.number),
        Marker::Task(true) => (format!("{} ", palette.symbols.check_on), palette.check_on),
        Marker::Task(false) => (format!("{} ", palette.symbols.check_off), palette.check_off),
    }
}

/// One row of a list item, aligned under its own text and nested by its indent.
///
/// The item's source indentation is drawn as nesting rather than dropped: a list
/// written with two spaces per level keeps the levels a reader needs to see which
/// item a sub-list belongs to. Wrapped rows hang under the item's text, not under
/// its marker, and the nesting gives way before the text does at a narrow width.
fn list_line(marker: Marker, text: &str, indent: usize, width: u16, palette: &Palette) -> Indented {
    let (mark, mark_style) = list_mark(marker, palette);
    let mark_width = UnicodeWidthStr::width(mark.as_str());
    let room = usize::from(width).saturating_sub(mark_width + MIN_TEXT_COLUMNS);
    let depth = (indent / NEST_COLUMNS).min(MAX_NEST).min(room / NEST_COLUMNS);
    let pad = depth * NEST_COLUMNS;
    let mut spans = Vec::with_capacity(4);
    if pad > 0 {
        spans.push(wrap::padding(pad));
    }
    spans.push(Span::styled(mark, mark_style));
    spans.extend(inline(text, palette.text, palette, 0));
    Indented::new(Line::from(spans), pad + mark_width)
}

/// Text that starts `indent` columns in, so an indented paragraph stays so.
fn with_indent(indent: usize, spans: Vec<Span<'static>>) -> Indented {
    if indent == 0 {
        return Indented::plain(Line::from(spans));
    }
    let mut all = Vec::with_capacity(spans.len() + 1);
    all.push(wrap::padding(indent));
    all.extend(spans);
    Indented::new(Line::from(all), indent)
}

/// Render one line's inline marks into styled spans.
///
/// Emphasis may contain more emphasis, so a paired marker renders its own body
/// through this function again, one level deeper and one modifier heavier. A
/// marker with no partner is the text it looks like: the half of it that has
/// arrived while a message streams is still text the model sent.
fn inline(text: &str, style: Style, palette: &Palette, depth: usize) -> Vec<Span<'static>> {
    if depth > MAX_NESTING {
        return vec![Span::styled(text.to_string(), style)];
    }
    if !text.bytes().any(opens_mark) {
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![Span::styled(text.to_string(), style)]
        };
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    let mut previous: Option<char> = None;
    while let Some(character) = rest.chars().next() {
        if character == '`' {
            let ticks = rest.bytes().take_while(|&byte| byte == b'`').count();
            let after_open = &rest[ticks..];
            if let Some((body, after_close)) = close_code_span(after_open, ticks) {
                push_plain(&mut spans, &mut plain, style);
                spans.push(Span::styled(body.to_string(), style.patch(palette.code)));
                rest = after_close;
                previous = Some('`');
                continue;
            }
            plain.push_str(&rest[..ticks]);
            rest = after_open;
            previous = Some('`');
            continue;
        }
        if let Some((shown, taken)) = literal(rest) {
            plain.push(shown);
            rest = &rest[taken..];
            previous = Some(shown);
            continue;
        }
        if let Some(address) = autolink(rest) {
            push_plain(&mut spans, &mut plain, style);
            spans.push(Span::styled(address.to_string(), style.patch(palette.link)));
            rest = &rest[address.len() + 2..];
            previous = Some('>');
            continue;
        }
        // An image cannot be drawn, so it reads as the link it holds.
        let image = usize::from(rest.starts_with("!["));
        if let Some((label, url, taken)) = link(&rest[image..]) {
            push_plain(&mut spans, &mut plain, style);
            spans.extend(inline(label, style.patch(palette.link), palette, depth + 1));
            // The address follows its text unless the text already is it.
            if url != label {
                spans.push(Span::styled(format!(" ({url})"), palette.url));
            }
            rest = &rest[image + taken..];
            previous = Some(')');
            continue;
        }
        if let Some((marker, inner, bounded)) = emphasis(rest, previous, style) {
            let body = &rest[marker.len()..];
            match close_emphasis(body, marker, bounded) {
                Some(end) => {
                    push_plain(&mut spans, &mut plain, style);
                    spans.extend(inline(&body[..end], inner, palette, depth + 1));
                    rest = &body[end + marker.len()..];
                    previous = Some(character);
                    continue;
                }
                // Markers with nothing between them, or none at all: the
                // marker characters are drawn rather than losing the text.
                None => {
                    plain.push_str(marker);
                    rest = body;
                    previous = marker.chars().last();
                    continue;
                }
            }
        }
        let after_first = &rest[character.len_utf8()..];
        let run_len = character.len_utf8() + after_first.bytes().position(opens_mark).unwrap_or(after_first.len());
        let chunk = &rest[..run_len];
        plain.push_str(chunk);
        previous = chunk.chars().next_back();
        rest = &rest[run_len..];
    }
    push_plain(&mut spans, &mut plain, style);
    spans
}

/// Whether a byte may start a mark [`inline`] reads.
fn opens_mark(byte: u8) -> bool {
    matches!(byte, b'*' | b'_' | b'`' | b'~' | b'[' | b'\\' | b'&' | b'<' | b'!')
}

/// A character written so that it is not a mark: `\*`, `&lt;`. Answers the
/// character and the bytes it took.
///
/// Only a backslash before a character that could be a mark goes away, so
/// `C:\Users`, `dir\.git` and `\\server` keep theirs.
fn literal(rest: &str) -> Option<(char, usize)> {
    const ENTITIES: [(&str, char); 7] = [
        ("&amp;", '&'),
        ("&lt;", '<'),
        ("&gt;", '>'),
        ("&quot;", '"'),
        ("&#39;", '\''),
        ("&apos;", '\''),
        ("&nbsp;", ' '),
    ];
    if let Some(after) = rest.strip_prefix('\\') {
        let escaped = after.chars().next()?;
        return matches!(
            escaped,
            '*' | '_' | '`' | '~' | '[' | ']' | '<' | '>' | '|' | '#' | '$' | '!'
        )
        .then_some((escaped, 1 + escaped.len_utf8()));
    }
    ENTITIES
        .iter()
        .find(|(entity, _)| rest.starts_with(entity))
        .map(|&(entity, shown)| (shown, entity.len()))
}

/// The address of `<https://…>`, which the brackets only mark as one.
fn autolink(rest: &str) -> Option<&str> {
    let (address, _) = rest.strip_prefix('<')?.split_once('>')?;
    let web = address.starts_with("https://") || address.starts_with("http://");
    (web && !address.contains(|found: char| found.is_whitespace() || found == '<')).then_some(address)
}

/// Whether the character after `before` is escaped by an odd run of backslashes.
fn is_escaped(before: &str) -> bool {
    before.bytes().rev().take_while(|&byte| byte == b'\\').count() % 2 == 1
}

/// The marker `rest` starts with, and the style its body takes.
///
/// `_` inside a word is part of the word — `snake_case` is an identifier, not
/// emphasis — so it only opens one at a word boundary.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn emphasis(rest: &str, previous: Option<char>, style: Style) -> Option<(&'static str, Style, bool)> {
    // Emphasis adds a modifier rather than replacing the style: a heading's
    // own colour stays its own when a word inside it is bold.
    let bold = style.add_modifier(Modifier::BOLD);
    let italic = style.add_modifier(Modifier::ITALIC);
    let boundary = !previous.is_some_and(is_word_char);
    let starts_tight = |after: &str| !after.starts_with(char::is_whitespace);
    if rest.starts_with("**") {
        starts_tight(rest.trim_start_matches('*')).then_some(("**", bold, false))
    } else if rest.starts_with("~~") && starts_tight(&rest[2..]) {
        Some(("~~", style.add_modifier(Modifier::CROSSED_OUT), false))
    } else if rest.starts_with("__") && boundary && starts_tight(&rest[2..]) && !rest[2..].starts_with('_') {
        Some(("__", bold, true))
    } else if rest.starts_with('*') && starts_tight(&rest[1..]) {
        Some(("*", italic, false))
    } else if rest.starts_with('_') && boundary && starts_tight(&rest[1..]) && !rest[1..].starts_with('_') {
        Some(("_", italic, true))
    } else {
        None
    }
}

/// Find the closing `marker` in `body`, requiring a non-whitespace preceding
/// character for every delimiter and skipping intraword `_` / `__` when
/// `bounded` is true so math (`2 * 3 * 4`, `2 ** 3 ** 4`) and identifiers
/// (`_private_field`, `foo__bar__baz`) stay intact. A marker inside a code span
/// is code and closes nothing.
fn close_emphasis(body: &str, marker: &str, bounded: bool) -> Option<usize> {
    let mut from = 0;
    while let Some(rel) = body[from..].find(marker) {
        if let Some(past) = past_code_span(body, from, from + rel) {
            from = past;
            continue;
        }
        let end = from + rel;
        let before = &body[..end];
        let after = &body[end + marker.len()..];
        let prev_char = before.chars().next_back();
        let valid_close = end > 0
            && !prev_char.is_some_and(char::is_whitespace)
            && !is_escaped(before)
            && (!bounded || (!after.chars().next().is_some_and(is_word_char) && prev_char != Some('_')));
        if valid_close {
            // Of `***`, the first star closes the italics opened inside.
            let inner_open = marker == "**" && body[end..].starts_with("***") && has_open_italic(before);
            return Some(end + usize::from(inner_open));
        }
        from = end + marker.len();
    }
    None
}

/// Whether `before` leaves an unclosed `*` italic span open, skipping code
/// spans, escapes, links, and closed inline spans.
fn has_open_italic(before: &str) -> bool {
    let (mut rest, mut previous) = (before, None);
    while let Some(character) = rest.chars().next() {
        let image = usize::from(rest.starts_with("!["));
        (rest, previous) = if character == '`' {
            let ticks = rest.bytes().take_while(|&b| b == b'`').count();
            let after = &rest[ticks..];
            (close_code_span(after, ticks).map_or(after, |(_, tail)| tail), Some('`'))
        } else if let Some((shown, taken)) = literal(rest) {
            (&rest[taken..], Some(shown))
        } else if let Some(address) = autolink(rest) {
            (&rest[address.len() + 2..], Some('>'))
        } else if let Some((_, _, taken)) = link(&rest[image..]) {
            (&rest[image + taken..], Some(')'))
        } else if let Some((marker, _, bounded)) = emphasis(rest, previous, Style::default()) {
            let body = &rest[marker.len()..];
            match close_emphasis(body, marker, bounded) {
                Some(close) => (&body[close + marker.len()..], Some(character)),
                None if marker == "*" => return !body.is_empty(),
                None => (body, marker.chars().last()),
            }
        } else {
            (&rest[character.len_utf8()..], Some(character))
        };
    }
    false
}

/// Where the first code span opened in `body[from..until]` ends, if there is one.
fn past_code_span(body: &str, from: usize, until: usize) -> Option<usize> {
    let mut at = from;
    while let Some(found) = body[at..until].find('`') {
        at += found;
        let ticks = body[at..].bytes().take_while(|&byte| byte == b'`').count();
        if let Some((_, after)) = close_code_span(&body[at + ticks..], ticks) {
            return Some(body.len() - after.len());
        }
        at += ticks;
        if at >= until {
            break;
        }
    }
    None
}

/// Body and trailing slice of a backtick code span opened by `ticks` backticks.
fn close_code_span(after_open: &str, ticks: usize) -> Option<(&str, &str)> {
    let bytes = after_open.as_bytes();
    let mut index = 0;
    while let Some(offset) = bytes[index..].iter().position(|&b| b == b'`') {
        let start = index + offset;
        let run = bytes[start..].iter().take_while(|&&b| b == b'`').count();
        if run == ticks {
            let raw = &after_open[..start];
            let trim = raw.len() >= 2 && raw.starts_with(' ') && raw.ends_with(' ') && raw.bytes().any(|b| b != b' ');
            let body = if trim { &raw[1..raw.len() - 1] } else { raw };
            return Some((body, &after_open[start + run..]));
        }
        index = start + run;
    }
    None
}

/// Text, address and byte length of `[text](address)` with balanced parens in address.
fn link(rest: &str) -> Option<(&str, &str, usize)> {
    let inner = rest.strip_prefix('[')?;
    let close = inner.find(']')?;
    let label = &inner[..close];
    if label.is_empty() || label.contains('[') {
        return None;
    }
    let after = inner.get(close + 1..)?.strip_prefix('(')?;
    let mut depth = 0usize;
    let end = after.char_indices().find_map(|(i, c)| match c {
        '(' => {
            depth += 1;
            None
        }
        ')' if depth == 0 => Some(i),
        ')' => {
            depth -= 1;
            None
        }
        _ => None,
    })?;
    let url = after[..end].split_whitespace().next()?;
    Some((label, url, 1 + close + 2 + end + 1))
}

/// Move the gathered plain text into the spans under its style.
fn push_plain(spans: &mut Vec<Span<'static>>, plain: &mut String, style: Style) {
    if plain.is_empty() {
        return;
    }
    spans.push(Span::styled(std::mem::take(plain), style));
}

#[cfg(test)]
#[path = "markdown_tests.rs"]
mod tests;

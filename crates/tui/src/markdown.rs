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
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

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
struct Palette {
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
    fn new(theme: &Theme, symbols: Symbols) -> Self {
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
        if let Some(open) = fence.take() {
            match open {
                Fence::Code {
                    marker,
                    mut highlighter,
                } => {
                    if !closes_fence(line, marker) {
                        // Inside a fence the text is code as typed, marks and all.
                        rows.push(code_line(line, &mut highlighter, theme, &palette));
                        fence = Some(Fence::Code { marker, highlighter });
                    }
                }
                Fence::Diagram(mut diagram) => {
                    if closes_fence(line, diagram.marker) {
                        rows.extend(diagram_rows(diagram, theme, &palette, width, options));
                    } else {
                        diagram.body.push(line);
                        fence = Some(Fence::Diagram(diagram));
                    }
                }
                Fence::Chart(mut chart) => {
                    if closes_fence(line, chart.marker) {
                        rows.extend(chart_rows(chart, theme, symbols, &palette, width, options));
                    } else {
                        chart.body.push(line);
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
                        label: complete,
                        body: Vec::new(),
                    }));
                }
                Some(CHART_TAG) => {
                    fence = Some(Fence::Chart(Diagram {
                        marker: opened,
                        label: complete,
                        body: Vec::new(),
                    }));
                }
                tag => {
                    fence = Some(Fence::Code {
                        marker: opened,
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
            rows.push(quote_line(depth, text, &palette));
            continue;
        }
        if let Some((marker, text)) = list_marker(body) {
            flush_table(&mut table_buf, true, &tctx, &mut rows);
            rows.push(list_line(marker, text, indent, width, &palette));
            continue;
        }
        if body.contains('|') {
            table_buf.push((indent, body));
            continue;
        }
        flush_table(&mut table_buf, true, &tctx, &mut rows);
        // Syntax the renderer does not claim stays as typed.
        rows.push(with_indent(indent, inline(body, palette.text, &palette, 0)));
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
        marker: &'static str,
        /// The lexer, which carries an open block comment from row to row.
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
    marker: &'static str,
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
            rows.extend(crate::chart::render_table_rows(
                &parsed,
                ctx.theme,
                ctx.symbols,
                ctx.width,
            ));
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

/// The fence marker this line opens a code block with, and its info string.
///
/// The info string is the language the block was tagged with; the renderer draws
/// its first word as a label and otherwise leaves the tag alone.
fn fence_info(line: &str) -> Option<(&'static str, &str)> {
    for marker in ["```", "~~~"] {
        if let Some(info) = line.strip_prefix(marker) {
            return Some((marker, info.trim()));
        }
    }
    None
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
    for character in line.chars() {
        if character == '\t' {
            let pad = TAB - column % TAB;
            expanded.push_str(&TAB_SPACES[..pad]);
            column += pad;
        } else {
            expanded.push(character);
            column += UnicodeWidthChar::width(character).unwrap_or(0);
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

/// One row of a block quote, with a thin bar per level of nesting.
fn quote_line(depth: usize, text: &str, palette: &Palette) -> Indented {
    let bar = format!("{} ", palette.symbols.rail_thin);
    let bar_width = UnicodeWidthStr::width(bar.as_str());
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(depth + 2);
    for _ in 0..depth {
        spans.push(Span::styled(bar.clone(), palette.dim));
    }
    spans.extend(inline(text, palette.quote, palette, 0));
    Indented::new(Line::from(spans), depth * bar_width)
}

/// One row of a list item, aligned under its own text and nested by its indent.
///
/// The item's source indentation is drawn as nesting rather than dropped: a list
/// written with two spaces per level keeps the levels a reader needs to see which
/// item a sub-list belongs to. Wrapped rows hang under the item's text, not under
/// its marker, and the nesting gives way before the text does at a narrow width.
fn list_line(marker: Marker, text: &str, indent: usize, width: u16, palette: &Palette) -> Indented {
    let (mark, mark_style) = match marker {
        Marker::Bullet => (format!("{} ", palette.symbols.bullet), palette.bullet),
        Marker::Number(number) => (format!("{number} "), palette.number),
        Marker::Task(true) => (format!("{} ", palette.symbols.check_on), palette.check_on),
        Marker::Task(false) => (format!("{} ", palette.symbols.check_off), palette.check_off),
    };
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
    if !text.bytes().any(|b| matches!(b, b'*' | b'_' | b'`' | b'~' | b'[')) {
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
        if let Some((label, url, taken)) = link(rest) {
            push_plain(&mut spans, &mut plain, style);
            spans.extend(inline(label, style.patch(palette.link), palette, depth + 1));
            // The address follows its text unless the text already is it.
            if url != label {
                spans.push(Span::styled(format!(" ({url})"), palette.url));
            }
            rest = &rest[taken..];
            previous = Some(')');
            continue;
        }
        if let Some((marker, inner)) = emphasis(rest, previous, style) {
            let body = &rest[marker.len()..];
            match body.find(marker) {
                Some(end) if end > 0 => {
                    push_plain(&mut spans, &mut plain, style);
                    spans.extend(inline(&body[..end], inner, palette, depth + 1));
                    rest = &body[end + marker.len()..];
                    previous = Some(character);
                    continue;
                }
                // Markers with nothing between them, or none at all: the
                // marker characters are drawn rather than losing the text.
                _ => {
                    plain.push_str(marker);
                    rest = body;
                    previous = marker.chars().last();
                    continue;
                }
            }
        }
        let after_first = &rest[character.len_utf8()..];
        let run_len = character.len_utf8()
            + after_first
                .bytes()
                .position(|b| matches!(b, b'*' | b'_' | b'`' | b'~' | b'['))
                .unwrap_or(after_first.len());
        let chunk = &rest[..run_len];
        plain.push_str(chunk);
        previous = chunk.chars().next_back();
        rest = &rest[run_len..];
    }
    push_plain(&mut spans, &mut plain, style);
    spans
}

/// The marker `rest` starts with, and the style its body takes.
///
/// `_` inside a word is part of the word — `snake_case` is an identifier, not
/// emphasis — so it only opens one at a word boundary.
fn emphasis(rest: &str, previous: Option<char>, style: Style) -> Option<(&'static str, Style)> {
    // Emphasis adds a modifier rather than replacing the style: a heading's
    // own colour stays its own when a word inside it is bold.
    let bold = style.add_modifier(Modifier::BOLD);
    let italic = style.add_modifier(Modifier::ITALIC);
    if rest.starts_with("**") {
        Some(("**", bold))
    } else if rest.starts_with("~~") {
        Some(("~~", style.add_modifier(Modifier::CROSSED_OUT)))
    } else if rest.starts_with("__") {
        Some(("__", bold))
    } else if rest.starts_with('*') {
        Some(("*", italic))
    } else if rest.starts_with('_') && !previous.is_some_and(char::is_alphanumeric) {
        Some(("_", italic))
    } else {
        None
    }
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
mod tests {
    use super::*;
    use crate::theme::SymbolPreset;
    use crate::theme::depth::{self, ColorDepth};

    fn rows_of(text: &str, width: u16, preset: SymbolPreset, color: ColorDepth, streaming: bool) -> Vec<Line<'static>> {
        let theme = depth::adapt(&Theme::default(), color);
        let options = Options {
            streaming,
            ..Options::default()
        };
        wrap::wrap_rows(render(text, &theme, preset.symbols(), width, options), width)
    }

    fn unicode(text: &str, width: u16) -> Vec<Line<'static>> {
        rows_of(text, width, SymbolPreset::Unicode, ColorDepth::TrueColor, false)
    }

    fn plain(line: &Line<'_>) -> String {
        line.spans.iter().map(|span| span.content.as_ref()).collect()
    }

    fn span_with<'a>(line: &'a Line<'static>, content: &str) -> &'a Span<'static> {
        line.spans
            .iter()
            .find(|span| span.content.trim() == content)
            .unwrap_or_else(|| panic!("no span {content:?} in {:?}", plain(line)))
    }

    #[test]
    fn text_split_where_the_lines_settle_draws_the_same_as_the_text_whole() {
        let sample = "# Title\r\n\r\nwords with `code`\n- one\n- two\n\n| a | b |\n| - | - |\n| 1 | 2 |\nafter the table\n\n\
            ```rust\nfn main() {\n\n}\n```\n```diagram\nA --> B\n```\n```chart\nbar\n```\n> quote\n---\n한글 문장\ntail";
        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();
        let options = Options {
            streaming: true,
            ..Options::default()
        };
        let mut settled_somewhere = false;
        for end in (0..=sample.len()).filter(|end| sample.is_char_boundary(*end)) {
            let text = &sample[..end];
            let whole = render_settling(text, &theme, symbols, 40, options);
            let (head, tail) = text.split_at(whole.settled_bytes);
            let mut halves = render(head, &theme, symbols, 40, options);
            assert_eq!(halves.len(), whole.settled_lines, "after {text:?}");
            halves.extend(render(tail, &theme, symbols, 40, options));
            assert_eq!(halves, whole.lines, "after {text:?}");
            assert_eq!(
                whole.lines,
                render(text, &theme, symbols, 40, options),
                "after {text:?}"
            );
            assert!(head.is_empty() || head.ends_with('\n'), "after {text:?}");
            settled_somewhere |= whole.settled_bytes > 0;
        }
        assert!(settled_somewhere);
    }

    #[test]
    fn a_code_block_has_a_language_row_a_rail_on_every_row_and_coloured_keywords() {
        let theme = Theme::default();
        let rows = unicode("```rust\nfn main() {}\n```\n", 40);
        assert_eq!(rows.len(), 2, "{:?}", rows.iter().map(plain).collect::<Vec<_>>());
        assert_eq!(plain(&rows[0]).trim_end(), "▏ rust");
        assert!(plain(&rows[1]).starts_with("▏ fn main() {}"), "{:?}", plain(&rows[1]));
        for row in &rows {
            assert_eq!(wrap::drawn_width(&plain(row)), 40);
            let rail = &row.spans[0];
            assert_eq!(rail.content, "▏");
            assert_eq!(rail.style.fg, Some(theme.surface.dim));
            assert!(
                row.spans
                    .iter()
                    .all(|span| span.style.bg == Some(theme.surface.surface_raised)),
                "every cell of the row sits on the raised face"
            );
        }
        assert_eq!(span_with(&rows[0], "rust").style.fg, Some(theme.core.muted));
        assert_eq!(span_with(&rows[1], "fn").style.fg, Some(theme.surface.syntax_keyword));
    }

    #[test]
    fn a_code_block_without_backgrounds_keeps_its_rail_and_drops_the_face() {
        let rows = rows_of(
            "```rust\nlet x = 1;\n```\n",
            30,
            SymbolPreset::Unicode,
            ColorDepth::None,
            false,
        );
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert!(plain(row).starts_with('▏'));
            assert!(
                row.spans
                    .iter()
                    .all(|span| span.style.bg.is_none() || span.style.bg == Some(Color::Reset))
            );
        }
    }

    #[test]
    fn a_fence_that_has_not_closed_yet_draws_what_has_arrived_as_code() {
        let rows = rows_of(
            "```rust\nlet x = 1;\nlet y",
            30,
            SymbolPreset::Unicode,
            ColorDepth::TrueColor,
            true,
        );
        let text: Vec<String> = rows.iter().map(|row| plain(row).trim_end().to_string()).collect();
        assert_eq!(text, vec!["▏ rust", "▏ let x = 1;", "▏ let y"]);

        // An opening line that is still being typed has no language row yet.
        let opening = rows_of("```ru", 30, SymbolPreset::Unicode, ColorDepth::TrueColor, true);
        assert!(
            opening.is_empty(),
            "{:?}",
            opening.iter().map(plain).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_long_code_line_wraps_and_every_row_keeps_the_rail() {
        let rows = unicode("```\naaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n```\n", 16);
        assert!(rows.len() >= 3, "{:?}", rows.iter().map(plain).collect::<Vec<_>>());
        for row in &rows {
            assert!(plain(row).starts_with("▏ "), "{:?}", plain(row));
            assert_eq!(wrap::drawn_width(&plain(row)), 16);
        }
    }

    #[test]
    fn the_ascii_preset_draws_a_code_block_and_a_list_with_ascii_only() {
        let source = "# T\n\n- a\n- [ ] b\n- [x] c\n\n> q\n\n```rust\nfn x() {}\n```\n\n---\n";
        let rows = rows_of(source, 30, SymbolPreset::Ascii, ColorDepth::None, false);
        for row in &rows {
            assert!(plain(row).is_ascii(), "{:?}", plain(row));
        }
        let text: Vec<String> = rows.iter().map(|row| plain(row).trim_end().to_string()).collect();
        assert!(text.contains(&"* a".to_string()), "{text:?}");
        assert!(text.contains(&"[ ] b".to_string()), "{text:?}");
        assert!(text.contains(&"[x] c".to_string()), "{text:?}");
        assert!(text.contains(&"| q".to_string()), "{text:?}");
        assert!(text.contains(&"| rust".to_string()), "{text:?}");
    }

    #[test]
    fn a_first_level_heading_gets_a_rule_and_the_others_do_not() {
        let theme = Theme::default();
        let rows = unicode("# Title\n## Sub\n### Third\n", 20);
        let text: Vec<String> = rows.iter().map(plain).collect();
        assert_eq!(text[0].trim_end(), "Title");
        assert_eq!(text[1], "─".repeat(20));
        assert_eq!(text[2].trim_end(), "Sub");
        assert_eq!(text[3].trim_end(), "Third");
        assert_eq!(text.len(), 4);
        assert_eq!(rows[1].spans[0].style.fg, Some(theme.surface.dim));
        let h1 = span_with(&rows[0], "Title").style;
        assert_eq!(h1.fg, Some(theme.surface.heading));
        assert!(h1.add_modifier.contains(Modifier::BOLD));
        assert_eq!(span_with(&rows[2], "Sub").style.fg, Some(theme.surface.heading));
        let h3 = span_with(&rows[3], "Third").style;
        assert_eq!(h3.fg, Some(theme.core.text));
        assert!(h3.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn bullets_numbers_and_tasks_are_drawn_with_the_preset_glyphs_and_roles() {
        let theme = Theme::default();
        let rows = unicode("- one\n1. two\n- [ ] three\n- [x] four\n", 30);
        let text: Vec<String> = rows.iter().map(|row| plain(row).trim_end().to_string()).collect();
        assert_eq!(text, vec!["• one", "1. two", "☐ three", "☑ four"]);
        assert_eq!(rows[0].spans[0].style.fg, Some(theme.core.accent));
        assert_eq!(rows[1].spans[0].style.fg, Some(theme.core.muted));
        assert_eq!(rows[3].spans[0].style.fg, Some(theme.core.success));
    }

    #[test]
    fn a_wrapped_list_item_hangs_under_its_text() {
        let rows = unicode("- alpha beta gamma delta epsilon\n", 16);
        assert!(rows.len() >= 2);
        assert!(plain(&rows[1]).starts_with("  "), "{:?}", plain(&rows[1]));
        assert!(!plain(&rows[1]).starts_with("• "));
    }

    #[test]
    fn inline_marks_become_styles_and_links_show_their_address() {
        let theme = Theme::default();
        let rows = unicode(
            "use `cargo` and **bold** and ~~gone~~ and [site](https://e.com/x) ok\n",
            80,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(
            plain(&rows[0]).trim_end(),
            "use cargo and bold and gone and site (https://e.com/x) ok"
        );
        assert_eq!(span_with(&rows[0], "cargo").style.fg, Some(theme.surface.code));
        assert!(span_with(&rows[0], "bold").style.add_modifier.contains(Modifier::BOLD));
        assert!(
            span_with(&rows[0], "gone")
                .style
                .add_modifier
                .contains(Modifier::CROSSED_OUT)
        );
        let link = span_with(&rows[0], "site").style;
        assert_eq!(link.fg, Some(theme.surface.link));
        assert!(link.add_modifier.contains(Modifier::UNDERLINED));
        assert_eq!(
            span_with(&rows[0], "(https://e.com/x)").style.fg,
            Some(theme.core.muted)
        );
    }

    #[test]
    fn a_link_whose_text_is_its_address_shows_it_once() {
        let rows = unicode("[https://e.com](https://e.com)\n", 60);
        assert_eq!(plain(&rows[0]).trim_end(), "https://e.com");
    }

    #[test]
    fn half_a_link_or_a_stray_mark_stays_as_typed() {
        for source in ["[a](b", "[](x)", "[a] (b)", "~", "~~", "a ~~b", "[[a]](b)"] {
            let rows = unicode(&format!("{source}\n"), 40);
            assert_eq!(plain(&rows[0]).trim_end(), source, "{source:?}");
        }
    }

    #[test]
    fn inline_code_preserves_markdown_characters_and_nested_backticks() {
        let theme = Theme::default();
        let rows = unicode("`a * b + c * d` and `arr[0](x)` and ``use `read` tool``\n", 80);
        assert_eq!(
            plain(&rows[0]).trim_end(),
            "a * b + c * d and arr[0](x) and use `read` tool"
        );
        assert_eq!(span_with(&rows[0], "a * b + c * d").style.fg, Some(theme.surface.code));
        assert_eq!(span_with(&rows[0], "arr[0](x)").style.fg, Some(theme.surface.code));
        assert_eq!(
            span_with(&rows[0], "use `read` tool").style.fg,
            Some(theme.surface.code)
        );
    }

    #[test]
    fn link_keeps_balanced_parentheses_in_address() {
        let rows = unicode(
            "[Rust](https://en.wikipedia.org/wiki/Rust_(programming_language)) ok\n",
            100,
        );
        assert_eq!(
            plain(&rows[0]).trim_end(),
            "Rust (https://en.wikipedia.org/wiki/Rust_(programming_language)) ok"
        );
    }

    #[test]
    fn a_quote_gets_a_thin_dim_bar_and_italic_muted_text() {
        let theme = Theme::default();
        let rows = unicode("> said so\n", 30);
        assert_eq!(plain(&rows[0]).trim_end(), "▏ said so");
        assert_eq!(rows[0].spans[0].style.fg, Some(theme.surface.dim));
        let text = span_with(&rows[0], "said so").style;
        assert_eq!(text.fg, Some(theme.core.muted));
        assert!(text.add_modifier.contains(Modifier::ITALIC));
    }

    #[test]
    fn a_horizontal_rule_spans_the_pane_in_the_dim_colour() {
        let theme = Theme::default();
        let rows = unicode("---\n", 25);
        assert_eq!(plain(&rows[0]), "─".repeat(25));
        assert_eq!(rows[0].spans[0].style.fg, Some(theme.surface.dim));
    }

    #[test]
    fn a_table_draws_with_the_preset_border_and_ascii_has_only_ascii_structure() {
        let source = "| name | qty |\n|------|-----|\n| apple | 3 |\n| pear | 12 |\n\n";
        let unicode_rows = unicode(source, 40);
        let top = plain(&unicode_rows[0]);
        assert!(
            top.starts_with('╭') && top.contains('┬') && top.trim_end().ends_with('╮'),
            "{top:?}"
        );
        assert!(
            plain(&unicode_rows[1]).starts_with("│ name"),
            "{:?}",
            plain(&unicode_rows[1])
        );
        assert!(plain(&unicode_rows[2]).starts_with('├'));
        assert!(
            unicode_rows
                .iter()
                .any(|row| plain(row).starts_with('╰') && plain(row).contains('┴'))
        );

        let ascii = rows_of(source, 40, SymbolPreset::Ascii, ColorDepth::None, false);
        for row in &ascii {
            assert!(plain(row).is_ascii(), "{:?}", plain(row));
        }
        assert_eq!(plain(&ascii[0]).trim_end(), "+-------+-----+");
        assert_eq!(plain(&ascii[1]).trim_end(), "| name  | qty |");
        assert_eq!(plain(&ascii[2]).trim_end(), "+-------+-----+");
        assert_eq!(plain(&ascii[3]).trim_end(), "| apple | 3   |");
    }

    #[test]
    fn a_table_wider_than_the_pane_cuts_cells_with_the_ellipsis_and_never_overflows() {
        let source = "| description | owner |\n|---|---|\n| a very long description of the task | somebody |\n\n";
        let theme = Theme::default();
        let rows = unicode(source, 24);
        assert!(
            rows.iter().any(|row| plain(row).contains('…')),
            "{:?}",
            rows.iter().map(plain).collect::<Vec<_>>()
        );
        for row in &rows {
            assert!(wrap::drawn_width(&plain(row)) <= 24, "{:?}", plain(row));
        }
        let header = span_with(&rows[1], "descript…").style;
        assert_eq!(header.fg, Some(theme.surface.heading));
        assert!(header.add_modifier.contains(Modifier::BOLD));
        assert_eq!(rows[0].spans[0].style.fg, Some(theme.surface.dim));

        let ascii = rows_of(source, 24, SymbolPreset::Ascii, ColorDepth::None, false);
        assert!(ascii.iter().any(|row| plain(row).contains("...")));
        assert!(ascii.iter().all(|row| plain(row).is_ascii()));
    }

    #[test]
    fn a_table_that_is_still_streaming_is_drawn_as_text_without_panicking() {
        let rows = rows_of(
            "| a | b |\n|---|---|\n| 1 |",
            30,
            SymbolPreset::Unicode,
            ColorDepth::TrueColor,
            true,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(plain(&rows[2]).trim_end(), "| 1 |");
    }
}

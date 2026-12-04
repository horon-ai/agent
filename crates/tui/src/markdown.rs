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

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::theme::{Symbols, Theme};
use crate::visual_blocks::{self, Ink};
use crate::wrap::Indented;

/// Columns a code block's lines are indented by, so the block reads as one.
const CODE_INDENT: usize = 2;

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
    /// A heading's text.
    heading: Style,
    /// A list marker, a quote bar, or a rule.
    marker: Style,
    /// The bullet before an unordered list item.
    bullet: &'static str,
    /// The bar before a block quote.
    quote: &'static str,
    /// The mark a horizontal rule is drawn with.
    rule: &'static str,
}

impl Palette {
    /// The palette a theme and a glyph set give.
    fn new(theme: &Theme, symbols: Symbols) -> Self {
        let text = Style::default().fg(theme.transcript.assistant_text);
        Self {
            text,
            // The theme's existing colours only: a new token would reject every
            // theme file already written.
            code: Style::default().fg(theme.transcript.tool_done),
            heading: Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD),
            marker: Style::default().fg(theme.core.muted),
            bullet: symbols.bullet,
            quote: symbols.quote,
            rule: symbols.rule,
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
    let palette = Palette::new(theme, symbols);
    let mut rows: Vec<Indented> = Vec::new();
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
        // An opening fence that is the last line of a message with no newline
        // after it may still be growing, so nothing is drawn for it yet: a
        // half-received ` ```ru ` must not flash a label that then changes.
        let complete = lines.peek().is_some() || text.ends_with('\n');
        let line = raw.trim_end();
        if let Some(open) = fence.take() {
            match open {
                Fence::Code(marker) => {
                    if !closes_fence(line, marker) {
                        // Inside a fence the text is code as typed, marks and all.
                        rows.push(code_line(line, &palette));
                        fence = Some(Fence::Code(marker));
                    }
                }
                Fence::Diagram(mut diagram) => {
                    if closes_fence(line, diagram.marker) {
                        rows.extend(diagram_rows(diagram, &palette, width, options));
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
                    fence = Some(Fence::Code(opened));
                    if complete && let Some(label) = tag {
                        rows.push(fence_label(label, &palette));
                    }
                }
            }
            continue;
        }
        if let Some(text) = heading(body) {
            flush_table(&mut table_buf, true, &tctx, &mut rows);
            rows.push(with_indent(indent, inline(text, palette.heading, &palette, 0)));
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
    if !table_buf.is_empty() {
        let settled = !options.streaming || ends_with_blank_line(text);
        flush_table(&mut table_buf, settled, &tctx, &mut rows);
    }
    // A visual fence that never closed is still growing, so its body is drawn
    // as the source it was rather than as a block that could still change.
    match fence {
        Some(Fence::Diagram(diagram)) => rows.extend(fence_source(DIAGRAM_TAG, diagram, &palette)),
        Some(Fence::Chart(chart)) => rows.extend(fence_source(CHART_TAG, chart, &palette)),
        _ => {}
    }
    rows
}

/// The info-string word that opens a diagram fence.
const DIAGRAM_TAG: &str = "diagram";

/// The info-string word that opens a chart fence.
const CHART_TAG: &str = "chart";

/// One open fence, as the lines after it are collected.
enum Fence<'a> {
    /// A fenced code block, drawn as typed.
    Code(&'static str),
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
fn diagram_rows(diagram: Diagram<'_>, palette: &Palette, width: u16, options: Options) -> Vec<Indented> {
    if options.visual_blocks
        && let Some(rows) = visual_blocks::flow(
            &diagram.body,
            width,
            Ink {
                node: palette.heading,
                arrow: palette.marker,
            },
        )
    {
        return rows;
    }
    fence_source(DIAGRAM_TAG, diagram, palette)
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
    fence_source(CHART_TAG, chart, palette)
}

/// The rows of a visual fence that falls back to code.
///
/// The label row and the indented body are exactly what a fenced code block
/// draws, so a malformed or oversized block loses none of its text.
fn fence_source(tag: &str, block: Diagram<'_>, palette: &Palette) -> Vec<Indented> {
    let mut rows = Vec::with_capacity(block.body.len() + 1);
    if block.label {
        rows.push(fence_label(tag, palette));
    }
    for line in block.body {
        rows.push(code_line(line, palette));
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
    let mut spans = vec![Span::raw(" ".repeat(CODE_INDENT))];
    spans.push(Span::styled(label.to_string(), palette.marker));
    Indented::new(Line::from(spans), CODE_INDENT)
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

/// The text of a heading line, without its marks.
fn heading(line: &str) -> Option<&str> {
    let hashes = line.chars().take_while(|found| *found == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = line.get(hashes..)?;
    // `#tag` is a word, not a heading: Markdown wants the space.
    let text = rest.strip_prefix(' ')?;
    Some(text.trim_end())
}

/// Whether the line is a thematic break rather than text.
fn is_rule(line: &str) -> bool {
    let marks: String = line.chars().filter(|found| !found.is_whitespace()).collect();
    if marks.chars().count() < 3 {
        return false;
    }
    let first = marks.chars().next().unwrap_or('-');
    matches!(first, '-' | '*' | '_') && marks.chars().all(|found| found == first)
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
    /// An ordered item, drawn with its own number and delimiter.
    Number(String),
}

/// The marker and text of a list item line.
fn list_marker(line: &str) -> Option<(Marker, &str)> {
    let digits: String = line.chars().take_while(|found| found.is_ascii_digit()).collect();
    if !digits.is_empty() {
        let rest = line.get(digits.len()..)?;
        for delimiter in ['.', ')'] {
            if let Some(text) = rest.strip_prefix(delimiter).and_then(|after| after.strip_prefix(' ')) {
                return Some((Marker::Number(format!("{digits}{delimiter}")), text));
            }
        }
    }
    for bullet in ['-', '*', '+'] {
        if let Some(text) = line.strip_prefix(bullet).and_then(|after| after.strip_prefix(' ')) {
            return Some((Marker::Bullet, text));
        }
    }
    None
}

/// One row of a code block: indented, tabs expanded, marks left alone.
fn code_line(line: &str, palette: &Palette) -> Indented {
    let mut spans = vec![Span::raw(" ".repeat(CODE_INDENT))];
    spans.push(Span::styled(expand_tabs(line), palette.code));
    Indented::new(Line::from(spans), CODE_INDENT)
}

/// Replace each tab with the spaces that keep the next character on its stop.
///
/// The wrapper counts cells, and a tab has no cell width of its own, so an
/// unexpanded tab would make the row wider than the pane it was measured for.
fn expand_tabs(line: &str) -> String {
    let mut expanded = String::with_capacity(line.len());
    for character in line.chars() {
        if character == '\t' {
            let column = UnicodeWidthStr::width(expanded.as_str());
            let pad = TAB - column % TAB;
            expanded.push_str(&" ".repeat(pad));
        } else {
            expanded.push(character);
        }
    }
    expanded
}

/// A horizontal rule, drawn across the pane.
fn rule(palette: &Palette, width: u16) -> Indented {
    let columns = usize::from(width).max(1);
    let glyph = UnicodeWidthStr::width(palette.rule).max(1);
    Indented::plain(Line::from(Span::styled(
        palette.rule.repeat(columns / glyph),
        palette.marker,
    )))
}

/// One row of a block quote, with a bar per level of nesting.
fn quote_line(depth: usize, text: &str, palette: &Palette) -> Indented {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for _ in 0..depth {
        spans.push(Span::styled(format!("{} ", palette.quote), palette.marker));
    }
    spans.extend(inline(text, palette.text, palette, 0));
    Indented::new(Line::from(spans), depth * 2)
}

/// One row of a list item, aligned under its own text and nested by its indent.
///
/// The item's source indentation is drawn as nesting rather than dropped: a list
/// written with two spaces per level keeps the levels a reader needs to see which
/// item a sub-list belongs to. Wrapped rows hang under the item's text, not under
/// its marker, and the nesting gives way before the text does at a narrow width.
fn list_line(marker: Marker, text: &str, indent: usize, width: u16, palette: &Palette) -> Indented {
    let mark = match marker {
        Marker::Bullet => format!("{} ", palette.bullet),
        Marker::Number(number) => format!("{number} "),
    };
    let mark_width = UnicodeWidthStr::width(mark.as_str());
    let room = usize::from(width).saturating_sub(mark_width + MIN_TEXT_COLUMNS);
    let depth = (indent / NEST_COLUMNS).min(MAX_NEST).min(room / NEST_COLUMNS);
    let lead = format!("{}{mark}", " ".repeat(depth * NEST_COLUMNS));
    let mut spans = vec![Span::styled(lead, palette.marker)];
    spans.extend(inline(text, palette.text, palette, 0));
    Indented::new(Line::from(spans), depth * NEST_COLUMNS + mark_width)
}

/// Text that starts `indent` columns in, so an indented paragraph stays so.
fn with_indent(indent: usize, spans: Vec<Span<'static>>) -> Indented {
    if indent == 0 {
        return Indented::plain(Line::from(spans));
    }
    let mut all = vec![Span::raw(" ".repeat(indent))];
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
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    let mut previous: Option<char> = None;
    if depth > MAX_NESTING {
        return vec![Span::styled(text.to_string(), style)];
    }
    while let Some(character) = rest.chars().next() {
        if let Some((marker, inner)) = emphasis(rest, previous, style, palette) {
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
        plain.push(character);
        rest = &rest[character.len_utf8()..];
        previous = Some(character);
    }
    push_plain(&mut spans, &mut plain, style);
    spans
}

/// The marker `rest` starts with, and the style its body takes.
///
/// `_` inside a word is part of the word — `snake_case` is an identifier, not
/// emphasis — so it only opens one at a word boundary.
fn emphasis(rest: &str, previous: Option<char>, style: Style, palette: &Palette) -> Option<(&'static str, Style)> {
    // Emphasis adds a modifier rather than replacing the style: a heading's
    // own colour stays its own when a word inside it is bold.
    let bold = style.add_modifier(Modifier::BOLD);
    let italic = style.add_modifier(Modifier::ITALIC);
    if rest.starts_with("**") {
        Some(("**", bold))
    } else if rest.starts_with("__") {
        Some(("__", bold))
    } else if rest.starts_with('`') {
        Some(("`", style.patch(palette.code)))
    } else if rest.starts_with('*') {
        Some(("*", italic))
    } else if rest.starts_with('_') && !previous.is_some_and(char::is_alphanumeric) {
        Some(("_", italic))
    } else {
        None
    }
}

/// Move the gathered plain text into the spans under its style.
fn push_plain(spans: &mut Vec<Span<'static>>, plain: &mut String, style: Style) {
    if plain.is_empty() {
        return;
    }
    spans.push(Span::styled(std::mem::take(plain), style));
}

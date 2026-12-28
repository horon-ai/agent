//! Block quotes: their marks, and the bars every row of one is drawn behind.

use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::{MAX_NEST, MIN_TEXT_COLUMNS, NEST_COLUMNS, Palette, heading, inline, leading, list_mark, list_marker};
use crate::wrap::{self, Indented};

/// The nesting depth and text of a block quote line.
pub(super) fn quote(line: &str) -> Option<(usize, &str)> {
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
pub(super) fn unquoted(line: &str, depth: usize) -> Option<&str> {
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

/// The thin bars in front of a quote's row, one per level of nesting, and the
/// columns they take.
///
/// Nesting is capped both by [`MAX_NEST`] and by the pane width (leaving at
/// least [`MIN_TEXT_COLUMNS`] for the quoted text) so deeply nested quotes
/// never crush text out of a narrow pane.
pub(super) fn quote_bars(depth: usize, width: u16, palette: &Palette) -> (Vec<Span<'static>>, usize) {
    let bar = format!("{} ", palette.symbols.rail_thin);
    let bar_width = UnicodeWidthStr::width(bar.as_str()).max(1);
    let room = usize::from(width).saturating_sub(MIN_TEXT_COLUMNS);
    let max_by_width = (room / bar_width).max(1);
    let drawn_depth = depth.clamp(1, MAX_NEST).min(max_by_width);
    let bars = vec![Span::styled(bar, palette.dim); drawn_depth];
    (bars, drawn_depth * bar_width)
}

/// One row of a block quote.
pub(super) fn quote_line(depth: usize, text: &str, width: u16, palette: &Palette) -> Indented {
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

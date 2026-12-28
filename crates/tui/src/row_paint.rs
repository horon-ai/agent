//! Rows written straight into the frame's buffer.
//!
//! The transcript pane hands the frame rows that are already wrapped to its
//! width, and most of their cells are plain ASCII: words, the blank a rail pads
//! its row with, code. `Paragraph` splits every span into grapheme clusters
//! before it writes a cell, which on a scrolled view of long tool output is most
//! of what a frame costs. [`draw`] writes the same cells: an ASCII span goes a
//! byte to a cell, and any other span is split exactly as `Paragraph` splits it.

use std::num::NonZeroU16;

use ratatui::buffer::{Buffer, CellDiffOption, CellWidth};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, StyledGrapheme};

/// Draw `rows` top to bottom in `area`, each truncated to its width, as an
/// unwrapped `Paragraph` of the same lines draws them.
pub(crate) fn draw<'r, 'l: 'r>(buf: &mut Buffer, area: Rect, rows: impl Iterator<Item = &'r Line<'l>>) {
    if area.is_empty() {
        return;
    }
    for (y, line) in (area.top()..area.bottom()).zip(rows) {
        row(buf, area.left(), y, area.width, line);
    }
}

/// One row: the line's own alignment places it, and cells past `width` are
/// dropped.
fn row(buf: &mut Buffer, left: u16, y: u16, width: u16, line: &Line<'_>) {
    let base = Style::default().patch(line.style);
    let mut x = match line.alignment.unwrap_or(Alignment::Left) {
        Alignment::Left => 0,
        Alignment::Center => (width / 2).saturating_sub(drawn_width(line, base, width) / 2),
        Alignment::Right => width.saturating_sub(drawn_width(line, base, width)),
    };
    let mut used: u16 = 0;
    for span in &line.spans {
        let content = span.content.as_ref();
        if content.is_ascii() {
            let style = base.patch(span.style);
            for byte in content.bytes() {
                // A control character is never drawn, as `Span::styled_graphemes`
                // leaves it out; every other ASCII byte is one cell.
                if byte.is_ascii_control() {
                    continue;
                }
                if used >= width {
                    return;
                }
                buf[(left + x, y)].set_char(char::from(byte)).set_style(style);
                x += 1;
                used += 1;
            }
            continue;
        }
        for StyledGrapheme { symbol, style } in span.styled_graphemes(base) {
            let cells = symbol.cell_width();
            if cells > width {
                continue;
            }
            if used + cells > width {
                return;
            }
            used += cells;
            if cells == 0 {
                continue;
            }
            buf[(left + x, y)].set_symbol(symbol).set_style(style);
            x += cells;
        }
    }
}

/// Make every emoji that a variation selector widens clear the cells it stands
/// on before it is written.
///
/// Terminals disagree on `⚠️`: some advance one column for it and some two. The
/// blank Ratatui writes after it, to wipe what an older frame left there, lands
/// one column late where it takes two, and pushes the rest of the row over the
/// text it has just written. Erasing first and leaving the second cell alone is
/// right in both, because the next cell is then addressed by its position.
pub(crate) fn settle_emoji(buf: &mut Buffer) {
    for cell in &mut buf.content {
        let symbol = cell.symbol();
        if symbol.len() < 4 || !symbol.contains('\u{fe0f}') {
            continue;
        }
        let Some(width) = NonZeroU16::new(symbol.cell_width()).filter(|width| width.get() > 1) else {
            continue;
        };
        let settled = format!("\x1b[{width}X{symbol}");
        cell.set_symbol(&settled)
            .set_diff_option(CellDiffOption::ForcedWidth(width));
    }
}

/// The cells `line` takes once truncated to `width`, which places a centred or
/// right-aligned row.
fn drawn_width(line: &Line<'_>, base: Style, width: u16) -> u16 {
    let mut used: u16 = 0;
    for span in &line.spans {
        let content = span.content.as_ref();
        if content.is_ascii() {
            for byte in content.bytes() {
                if byte.is_ascii_control() {
                    continue;
                }
                if used >= width {
                    return used;
                }
                used += 1;
            }
            continue;
        }
        for StyledGrapheme { symbol, .. } in span.styled_graphemes(base) {
            let cells = symbol.cell_width();
            if cells > width {
                continue;
            }
            if used + cells > width {
                return used;
            }
            used += cells;
        }
    }
    used
}

#[cfg(test)]
mod tests {
    use ratatui::style::{Color, Modifier};
    use ratatui::text::Span;
    use ratatui::widgets::{Paragraph, Widget};

    use super::*;

    /// The buffer an unwrapped `Paragraph` draws for `lines` in `area`, and the
    /// one [`draw`] draws, each over the same starting cells.
    fn both(lines: &[Line<'static>], area: Rect) -> (Buffer, Buffer) {
        let mut start = Buffer::empty(Rect::new(0, 0, area.right() + 2, area.bottom() + 1));
        // Cells that already hold something, as a frame's buffer may.
        for x in 0..start.area.width {
            start[(x, 0)].set_symbol("#").set_bg(Color::Blue);
        }
        let mut expected = start.clone();
        Paragraph::new(lines.to_vec()).render(area, &mut expected);
        let mut actual = start;
        draw(&mut actual, area, lines.iter());
        (expected, actual)
    }

    #[test]
    fn a_widened_emoji_erases_its_cells_and_the_text_after_it_keeps_its_place() {
        let area = Rect::new(0, 0, 12, 1);
        let frame = |text: &'static str| {
            let mut buf = Buffer::empty(area);
            draw(&mut buf, area, [Line::from(text)].iter());
            settle_emoji(&mut buf);
            buf
        };
        let (old, new) = (frame("a─────────"), frame("⚠️ 경고 x"));
        let cells: Vec<(u16, String)> = old
            .diff(&new)
            .into_iter()
            .map(|(x, _, cell)| (x, cell.symbol().to_string()))
            .collect();
        // Nothing is written to the emoji's second cell, so the terminal is
        // told where the blank after it goes.
        assert_eq!(cells[0], (0, "\x1b[2X⚠️".to_string()));
        assert_eq!(cells[1], (2, " ".to_string()));
        assert_eq!(cells[2], (3, "경".to_string()));
        assert!(new.diff(&frame("⚠️ 경고 x")).is_empty());
    }

    #[test]
    fn rows_are_drawn_cell_for_cell_as_a_paragraph_draws_them() {
        let rail = Style::default().fg(Color::Rgb(122, 162, 247));
        let face = Style::default().bg(Color::Rgb(30, 32, 48));
        let lines: Vec<Line<'static>> = vec![
            // A rail card row: the rail, a blank, text and the face's padding.
            Line::from(vec![
                Span::styled("▌", rail),
                Span::styled(" ", face),
                Span::styled("cargo test --locked", face.add_modifier(Modifier::BOLD)),
                Span::styled(" ".repeat(20), face),
            ]),
            // Wide text, a combining mark and an emoji.
            Line::from("한글 漢字 e\u{301} 🙂 mixed with ASCII"),
            // Control characters are dropped, a tab included.
            Line::from("tab\there\r\nand\u{7f}bell\u{7}"),
            // Longer than the row: truncated, with a wide character at the edge.
            Line::from(format!("{}가나다", "x".repeat(25))),
            Line::from("right").alignment(Alignment::Right),
            Line::from(vec![Span::raw("centred "), Span::raw("한글")]).alignment(Alignment::Center),
            Line::styled(
                "whole line style",
                Style::default().fg(Color::Red).add_modifier(Modifier::ITALIC),
            ),
            Line::default(),
            Line::from(vec![Span::raw(""), Span::styled("after an empty span", rail)]),
            Line::from("this row is below the area and never drawn"),
        ];
        for area in [Rect::new(1, 0, 28, 9), Rect::new(0, 1, 7, 9), Rect::new(2, 0, 1, 9)] {
            let (expected, actual) = both(&lines, area);
            assert_eq!(actual, expected, "area {area:?}");
        }
    }

    #[test]
    fn an_empty_area_draws_nothing() {
        let lines = vec![Line::from("text")];
        let (expected, actual) = both(&lines, Rect::new(0, 0, 0, 3));
        assert_eq!(actual, expected);
    }
}

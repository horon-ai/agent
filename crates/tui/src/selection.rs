//! Selecting conversation text with the mouse, and copying it on request.
//!
//! The client holds the terminal's mouse capture so the wheel scrolls the
//! transcript, and while it does the terminal's own drag selection never sees
//! the drag. The client therefore selects itself: a left-button drag marks a
//! range and the frame paints it reversed. Nothing is copied when the button
//! goes up; `ctrl+c` (or `cmd+c` where the terminal reports it) copies the
//! range and clears it.
//!
//! A point is kept in conversation rows, counted up from the last row, not in
//! screen cells: scrolling moves the rows under the pointer, and the range
//! stays on the text it covered. Dragging past the top or the bottom edge of
//! the pane scrolls it and keeps extending the range, and the copy reads rows
//! that have scrolled off screen as well as those on it.

use ratatui::buffer::{Buffer, CellWidth};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

/// One end of a selection: a column, and a conversation row counted from the
/// last one (0 is the newest row).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub column: u16,
    pub distance: usize,
}

/// Which pane edge a drag has run past.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Above,
    Below,
}

/// Where the conversation rows sat on the last frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Geometry {
    /// Screen row of the pane's first row.
    pub top: u16,
    /// Conversation rows drawn, from `top` down.
    pub rows: usize,
    /// Columns the rows were wrapped to.
    pub width: u16,
    /// Rows below the bottom one drawn (the scroll offset).
    pub offset: usize,
    /// Screen column of the rows' first column. The conversation pane starts
    /// at the left edge; a panel drawn inside a border and padding does not.
    pub left: u16,
}

impl Geometry {
    /// The point under screen cell (`column`, `row`), and the edge the pointer
    /// has run past when it is outside the rows. A point past an edge is the
    /// nearest drawn row's end, so the range reaches the edge of what is shown.
    pub fn locate(&self, column: u16, row: u16) -> (Point, Option<Edge>) {
        let column = column.saturating_sub(self.left);
        let last = self.width.saturating_sub(1);
        if self.rows == 0 {
            return (
                Point {
                    column: 0,
                    distance: self.offset,
                },
                None,
            );
        }
        if row < self.top {
            let point = Point {
                column: 0,
                distance: self.offset + self.rows - 1,
            };
            return (point, Some(Edge::Above));
        }
        let index = usize::from(row - self.top);
        if index >= self.rows {
            let point = Point {
                column: last,
                distance: self.offset,
            };
            return (point, Some(Edge::Below));
        }
        let point = Point {
            column: column.min(last),
            distance: self.offset + self.rows - 1 - index,
        };
        (point, None)
    }

    /// The screen row conversation row `distance` is drawn on, if it is drawn.
    fn screen_row(&self, distance: usize) -> Option<u16> {
        let from_bottom = distance.checked_sub(self.offset)?;
        if from_bottom >= self.rows {
            return None;
        }
        let index = u16::try_from(self.rows - 1 - from_bottom).unwrap_or(u16::MAX);
        Some(self.top.saturating_add(index))
    }
}

/// One mouse selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// Where the button went down.
    anchor: Point,
    /// Where the pointer is now.
    head: Point,
    /// The button is still held.
    dragging: bool,
    /// The pane edge the held pointer is past, which keeps scrolling.
    edge: Option<Edge>,
}

impl Selection {
    /// A selection that starts and ends at `point`.
    pub fn start(point: Point) -> Self {
        Self {
            anchor: point,
            head: point,
            dragging: true,
            edge: None,
        }
    }

    /// Follow the pointer while the button is held.
    pub fn extend(&mut self, point: Point, edge: Option<Edge>) {
        if self.dragging {
            self.head = point;
            self.edge = edge;
        }
    }

    /// Let the button go, and say whether the selection covers more than the
    /// cell it started on; a plain click selects nothing.
    pub fn finish(&mut self) -> bool {
        self.dragging = false;
        self.edge = None;
        !self.is_empty()
    }

    /// Whether anything beyond one cell is selected.
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// The edge a held drag is past, which the loop scrolls toward.
    pub fn scrolling(&self) -> Option<Edge> {
        self.edge.filter(|_| self.dragging)
    }

    /// The first and last point, in reading order: the older row first.
    fn ordered(&self) -> (Point, Point) {
        let (a, h) = (self.anchor, self.head);
        if (std::cmp::Reverse(a.distance), a.column) <= (std::cmp::Reverse(h.distance), h.column) {
            (a, h)
        } else {
            (h, a)
        }
    }

    /// The conversation rows the range covers: the newest row's distance and
    /// how many rows, counting up from it, the copy has to read.
    pub fn covered(&self) -> (usize, usize) {
        let (first, last) = self.ordered();
        (last.distance, first.distance - last.distance + 1)
    }

    /// The columns selected on conversation row `distance`, inclusive.
    fn columns_between(first: Point, last: Point, distance: usize, width: u16) -> Option<(u16, u16)> {
        if distance > first.distance || distance < last.distance {
            return None;
        }
        let from = if distance == first.distance { first.column } else { 0 };
        let to = if distance == last.distance {
            last.column
        } else {
            width.saturating_sub(1)
        };
        (from <= to).then_some((from, to))
    }

    /// Paint the rows of the selection that are on screen reversed.
    ///
    /// A held drag past an edge is pinned to the edge row first, so the range
    /// grows with the rows the scroll brings in.
    pub fn paint(&mut self, buffer: &mut Buffer, geometry: &Geometry) {
        if let Some(edge) = self.scrolling()
            && geometry.rows > 0
        {
            self.head = match edge {
                Edge::Above => Point {
                    column: 0,
                    distance: geometry.offset + geometry.rows - 1,
                },
                Edge::Below => Point {
                    column: geometry.width.saturating_sub(1),
                    distance: geometry.offset,
                },
            };
        }
        if self.is_empty() || geometry.rows == 0 {
            return;
        }
        let area = buffer.area;
        let (first, last) = self.ordered();
        let vis_low = geometry.offset;
        let vis_high = geometry.offset + geometry.rows - 1;
        let start = last.distance.max(vis_low);
        let end = first.distance.min(vis_high);
        if start > end {
            return;
        }
        let right = geometry.left.saturating_add(geometry.width).min(area.right());
        if right <= geometry.left {
            return;
        }
        for distance in start..=end {
            let Some(row) = geometry.screen_row(distance) else {
                continue;
            };
            let Some((from, to)) = Self::columns_between(first, last, distance, geometry.width) else {
                continue;
            };
            if row >= area.bottom() {
                continue;
            }
            let mut from = from.saturating_add(geometry.left);
            if from >= right {
                continue;
            }
            let mut to = to.saturating_add(geometry.left).min(right.saturating_sub(1));
            if from > to {
                continue;
            }
            if from > geometry.left && buffer[(from - 1, row)].symbol().cell_width() == 2 {
                from -= 1;
            }
            if to + 1 < right && buffer[(to, row)].symbol().cell_width() == 2 {
                to += 1;
            }
            for column in from..=to {
                buffer[(column, row)].modifier.insert(Modifier::REVERSED);
            }
        }
    }

    /// The selected text, from the conversation rows the range covers.
    ///
    /// `rows` are the rows ending at the range's newest row, oldest first, as
    /// the pane would draw them; there may be fewer when the range reaches the
    /// first row of the conversation. A row that starts with one of the `decor`
    /// glyphs (a card's rail) loses it and the blank after it: the rail marks
    /// the card on screen and is not part of what the card says. Rows one line
    /// was wrapped to are that line again.
    pub fn text(&self, rows: &[Line<'static>], width: u16, decor: &[&str]) -> String {
        let (first, last) = self.ordered();
        let mut out = String::with_capacity(rows.len().saturating_mul(32));
        let mut any = false;
        let mut blanks = String::new();
        let mut quote_bars = 0usize;
        for (index, row) in rows.iter().enumerate() {
            let distance = last.distance + (rows.len() - 1 - index);
            let Some((from, to)) = Self::columns_between(first, last, distance, width) else {
                continue;
            };
            let joined = any && crate::wrap::continues(row);
            if joined {
                out.push_str(&blanks);
            } else if any {
                out.push('\n');
            }
            any = true;
            blanks = push_sliced_columns(&mut out, row, from, to, decor, joined, &mut quote_bars);
        }
        out
    }
}

fn is_active_quote_bar(span: &Span<'_>, decor: &[&str]) -> bool {
    span.content
        .strip_suffix(' ')
        .is_some_and(|glyph| !glyph.is_empty() && decor.contains(&glyph))
}

fn leading_quote_bars(spans: &[Span<'static>], decor: &[&str]) -> usize {
    let mut count = 0usize;
    for span in spans {
        let mut rest = span.content.as_ref();
        let mut matched = false;
        while let Some(after) = decor
            .iter()
            .filter(|glyph| !glyph.is_empty())
            .find_map(|glyph| rest.strip_prefix(glyph).and_then(|s| s.strip_prefix(' ')))
        {
            count += 1;
            rest = after;
            matched = true;
        }
        if !matched || !rest.is_empty() {
            break;
        }
    }
    count
}

/// Append the characters of `row` in columns `from..=to`, padding trimmed, and
/// answer the blanks the text itself ended in. A `joined` row also loses the
/// indent that keeps it under the row before.
///
/// A first span that is one of the `decor` glyphs, and the blank span after
/// it, still take their columns (the range is in screen columns) but add no
/// characters. A row that also ends in that glyph is a table row, whose left
/// border is text (the ascii rail and table border are both `|`), and keeps it.
fn push_sliced_columns(
    out: &mut String,
    row: &Line<'static>,
    from: u16,
    to: u16,
    decor: &[&str],
    joined: bool,
    quote_bars: &mut usize,
) -> String {
    let row_start = out.len();
    let from = usize::from(from);
    let to = usize::from(to);
    let mut column = 0usize;
    // A railed row ends in the blank its rail pads it with; a table row ends
    // in its own border. Text that merely ends in `|` (a shell pipe in a code
    // block) is still railed.
    let railed = row.spans.first().is_some_and(|span| {
        decor.contains(&span.content.as_ref())
            && (row.spans.len() == 1 || row.spans.last().is_some_and(|end| end.content != span.content))
    });
    let rail_skipped = match row.spans.get(1) {
        Some(gap) if railed && !gap.content.is_empty() && gap.content.chars().all(|c| c == ' ') => 2,
        _ if railed => 1,
        _ => 0,
    };
    let text = row.spans.len() - usize::from(railed && row.spans.len() > rail_skipped);
    let content_spans = &row.spans[rail_skipped..text];
    let repeated_bars = if joined {
        content_spans
            .iter()
            .take(*quote_bars)
            .take_while(|span| is_active_quote_bar(span, decor))
            .count()
    } else {
        *quote_bars = leading_quote_bars(content_spans, decor);
        0
    };
    let skipped = rail_skipped + repeated_bars;
    let mut last_included = false;
    let indented = joined && skipped + 1 < text && row.spans[skipped].content.chars().all(|c| c == ' ');
    let skipped = skipped + usize::from(indented);
    'spans: for (index, span) in row.spans[..text].iter().enumerate() {
        for grapheme in span.content.graphemes(true) {
            let width = crate::wrap::drawn_width(grapheme);
            if width == 0 {
                // Zero-width marks (standalone combining accents, variation
                // selectors, ZWJ) belong to the preceding grapheme: keep them
                // when that grapheme was selected, and drop control characters.
                if last_included && !grapheme.chars().all(char::is_control) {
                    out.push_str(grapheme);
                }
                continue;
            }
            if column > to {
                break 'spans;
            }
            let overlaps = column + width > from;
            let included = overlaps && index >= skipped;
            if included {
                out.push_str(grapheme);
            }
            last_included = included;
            column += width;
        }
    }
    let trimmed_len = out[row_start..].trim_end().len();
    out.split_off(row_start + trimmed_len)
}

impl crate::app::App {
    /// Scroll toward the edge a held drag is past, one row per pass of the
    /// loop. Answers whether the view moved, so a frame is drawn for it. The
    /// `/session` panel, when open, owns the drag and scrolls its own report.
    pub(crate) fn drag_autoscroll(&mut self) -> bool {
        if let Some(info) = self.info.as_mut() {
            return info.drag_scroll();
        }
        match self.selection.as_ref().and_then(Selection::scrolling) {
            Some(Edge::Above) => {
                self.scroll.up(1);
                true
            }
            Some(Edge::Below) if !self.scroll.is_following() => {
                self.scroll.down(1);
                true
            }
            _ => false,
        }
    }

    /// Copy the selection, including rows scrolled off screen, and clear it.
    /// Answers whether there was a selection to copy.
    pub(crate) fn copy_mouse_selection(&mut self) -> bool {
        let Some(selection) = self.selection.take().filter(|selection| !selection.is_empty()) else {
            return false;
        };
        let (newest, count) = selection.covered();
        let width = self.pane.width;
        let rows = crate::pane::rows_ending_at(self, width, newest, count);
        let decor = [self.symbols.rail, self.symbols.rail_thin];
        let text = selection.text(&rows, width, &decor);
        let label = crate::i18n::screen(self.language, crate::i18n::ScreenKey::CopyLabelSelection);
        self.request_copy(label, text);
        true
    }
}

/// Paint the app's selection over the finished frame.
pub(crate) fn paint(frame: &mut ratatui::Frame<'_>, app: &mut crate::app::App) {
    let geometry = app.pane;
    if let Some(selection) = app.selection.as_mut() {
        selection.paint(frame.buffer_mut(), &geometry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;
    use ratatui::style::{Color, Style};

    #[test]
    fn a_wrapped_quote_is_copied_as_one_line_without_the_repeated_bar() {
        let line = Line::from(vec!["▏ ".into(), "words that go on".into()]);
        let rows = crate::wrap::wrap_indented(&line, 12, 2);
        assert!(rows.len() > 1);
        let mut selection = Selection::start(Point {
            column: 0,
            distance: rows.len() - 1,
        });
        selection.extend(
            Point {
                column: 11,
                distance: 0,
            },
            None,
        );
        selection.finish();
        assert_eq!(selection.text(&rows, 12, &["▌", "▏"]), "▏ words that go on");

        // An unquoted wrapped line whose continuation begins with a literal `| ` keeps it.
        let unquoted = Line::from(vec![
            Span::raw("Run some command "),
            Span::styled("ls -la", Style::default().fg(Color::Cyan)),
            Span::raw(" | "),
            Span::styled("grep foo", Style::default().fg(Color::Cyan)),
        ]);
        let unquoted_rows = crate::wrap::wrap_indented(&unquoted, 25, 0);
        assert!(unquoted_rows.len() > 1);
        let mut sel = Selection::start(Point {
            column: 0,
            distance: unquoted_rows.len() - 1,
        });
        sel.extend(
            Point {
                column: 24,
                distance: 0,
            },
            None,
        );
        sel.finish();
        assert_eq!(
            sel.text(&unquoted_rows, 25, &["▌", "▏"]),
            "Run some command ls -la | grep foo"
        );
        assert_eq!(
            sel.text(&unquoted_rows, 25, &["|", "|"]),
            "Run some command ls -la | grep foo"
        );

        // A quoted wrapped line containing a literal `| ` drops only the repeated quote bar.
        let quoted_pipe = Line::from(vec![
            Span::styled("▏ ", Style::default().fg(Color::DarkGray)),
            Span::raw("some quoted text "),
            Span::styled("ls -la", Style::default().fg(Color::Cyan)),
            Span::raw(" | "),
            Span::styled("grep foo", Style::default().fg(Color::Cyan)),
        ]);
        let qp_rows = crate::wrap::wrap_indented(&quoted_pipe, 27, 2);
        assert!(qp_rows.len() > 1);
        let mut sel = Selection::start(Point {
            column: 0,
            distance: qp_rows.len() - 1,
        });
        sel.extend(
            Point {
                column: 26,
                distance: 0,
            },
            None,
        );
        sel.finish();
        assert_eq!(
            sel.text(&qp_rows, 27, &["▌", "▏"]),
            "▏ some quoted text ls -la | grep foo"
        );

        // A railed card containing a wrapped quote drops both the card rail and the repeated quote bar.
        let sides = crate::wrap::Sides::rail("▌", Style::default().fg(Color::Red), Style::default());
        let railed_rows = crate::wrap::wrap_rows(
            vec![crate::wrap::Indented::boxed(
                Line::from(vec![
                    Span::styled("▏ ", Style::default().fg(Color::DarkGray)),
                    Span::raw("words that go on"),
                ]),
                2,
                sides,
            )],
            14,
        );
        assert!(railed_rows.len() > 1);
        let mut sel = Selection::start(Point {
            column: 0,
            distance: railed_rows.len() - 1,
        });
        sel.extend(
            Point {
                column: 13,
                distance: 0,
            },
            None,
        );
        sel.finish();
        assert_eq!(sel.text(&railed_rows, 14, &["▌", "▏"]), "▏ words that go on");
    }

    #[test]
    fn painting_selection_after_narrow_resize_or_inside_overlay_stays_in_bounds() {
        // Selection made on a 100-column screen, then painted after resizing to 30 columns.
        let mut selection = Selection::start(Point {
            column: 60,
            distance: 0,
        });
        selection.extend(
            Point {
                column: 80,
                distance: 0,
            },
            None,
        );
        selection.finish();

        let mut narrow = Buffer::empty(Rect::new(0, 0, 30, 5));
        let narrow_geometry = Geometry {
            top: 0,
            rows: 5,
            width: 30,
            offset: 0,
            left: 0,
        };
        selection.paint(&mut narrow, &narrow_geometry);

        // Selection inside a narrower overlay must never bleed past `left + width`.
        let mut wide = Buffer::empty(Rect::new(0, 0, 40, 5));
        let mut overlay_sel = Selection::start(Point { column: 0, distance: 0 });
        overlay_sel.extend(
            Point {
                column: 25,
                distance: 0,
            },
            None,
        );
        overlay_sel.finish();
        let overlay_geometry = Geometry {
            top: 1,
            rows: 3,
            width: 10,
            offset: 0,
            left: 5,
        };
        overlay_sel.paint(&mut wide, &overlay_geometry);
        assert!(wide[(5, 3)].modifier.contains(Modifier::REVERSED));
        assert!(wide[(14, 3)].modifier.contains(Modifier::REVERSED));
        assert!(
            !wide[(15, 3)].modifier.contains(Modifier::REVERSED),
            "selection bled past overlay right edge"
        );
    }

    #[test]
    fn grapheme_width_selection_after_variation_selector_emoji_matches_rendered_columns() {
        // "❤️ " occupies 2 + 1 = 3 cells in ratatui; "한국어" starts at col 3 (cols 3..=8).
        let row = Line::from("❤️ 한국어 끝");
        let mut sel = Selection::start(Point { column: 3, distance: 0 });
        sel.extend(Point { column: 8, distance: 0 }, None);
        sel.finish();
        assert_eq!(sel.text(&[row], 20, &[]), "한국어");
    }

    #[test]
    fn a_line_wrapped_to_several_rows_is_copied_as_one_line() {
        use crate::wrap::{Indented, Sides, wrap_rows};
        use ratatui::style::Style;
        let url = "https://example.com/a/very/long/path?with=a&query=string";
        let said = format!("한국어 문장이 길어서 여러 줄로 나뉘고 {url} 뒤에도  이어집니다");
        let rail = Sides::rail("▌", Style::default(), Style::default());
        let boxed = Sides::boxed("│", Style::default());
        let copied = |lines: Vec<Indented>, width: u16| {
            let rows = wrap_rows(lines, width);
            let mut sel = Selection::start(Point {
                column: 0,
                distance: rows.len() - 1,
            });
            sel.extend(
                Point {
                    column: width - 1,
                    distance: 0,
                },
                None,
            );
            sel.text(&rows, width, &["▌"])
        };
        for width in 12..60 {
            let lines = vec![
                Indented::new(Line::from(said.clone()), 2),
                Indented::plain(Line::from("next line")),
                Indented::boxed(Line::from(said.clone()), 0, rail),
            ];
            assert_eq!(copied(lines, width), format!("{said}\nnext line\n{said}"), "{width}");
        }
        let in_a_box = copied(vec![Indented::boxed(Line::from("one two three"), 0, boxed)], 12);
        assert_eq!(in_a_box.lines().count(), 3, "{in_a_box}");
    }
}

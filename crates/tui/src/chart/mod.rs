//! Terminal chart data model, Markdown table analyzer, planner, fence parser, and renderer.
//!
//! Assistant replies frequently compare measurements in GFM Markdown tables or
//! explicit `chart` code fences. This module owns the typed intermediate model
//! shared by the table analyzer, the chart planner, the fence parser, and the
//! cell renderer, keeping all parsing and layout deterministic and local to `horon-tui`.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::markdown::{Palette, cell_lines};
use crate::theme::symbols::Border;
use crate::theme::{Symbols, Theme};
use crate::wrap::{self, Indented};

pub mod fence;
mod keywords;
pub mod model;
pub mod plan;
pub mod render;
pub mod table;

pub use fence::{MAX_FENCE_BYTES, parse_chart_fence};
pub use model::{ChartKind, ChartPanel, ChartPoint, ChartSeries, ChartSpec, Dimension, PanelBar, Polarity, ScaleMode};
pub use plan::{infer_polarity, plan_chart, plan_table_chart};
pub use render::{MIN_CHART_WIDTH, render_chart, series_color};
pub use table::{
    ColumnAlign, ColumnAnalysis, ColumnRole, NumberCell, ParsedCell, ParsedTable, RawCell, TableAnalysis,
    analyze_table, parse_cell, parse_table, strip_inline_marks,
};

/// Parse, plan, and render a GFM Markdown table into chart rows when chart-worthy.
pub fn render_markdown_table_chart(
    lines: &[&str],
    theme: &Theme,
    symbols: Symbols,
    width: u16,
) -> Option<Vec<Indented>> {
    let parsed = parse_table(lines)?;
    let spec = plan_table_chart(&parsed)?;
    render_chart(&spec, theme, symbols, width)
}

/// Parse and render a closed ```` ```chart ```` fence body into chart rows.
pub fn render_fence_chart(body: &[&str], theme: &Theme, symbols: Symbols, width: u16) -> Option<Vec<Indented>> {
    let spec = parse_chart_fence(body)?;
    render_chart(&spec, theme, symbols, width)
}

/// The glyphs where a table's column lines meet its top, header and bottom
/// borders. [`crate::theme::Border`] names corners and tees but not these
/// junctions, so the unicode presets share them here and the ascii preset
/// meets every line with `+`.
struct Junctions {
    top: &'static str,
    cross: &'static str,
    bottom: &'static str,
}

impl Junctions {
    fn of(border: &Border) -> Self {
        if *border == Border::ASCII {
            Self {
                top: "+",
                cross: "+",
                bottom: "+",
            }
        } else {
            Self {
                top: "┬",
                cross: "┼",
                bottom: "┴",
            }
        }
    }
}

/// One horizontal border of a table: `left`, a run of `horizontal` per column
/// (a blank column wider on each side), `joint` between columns, `right`.
fn border_row(left: &str, joint: &str, right: &str, widths: &[usize], horizontal: &str, style: Style) -> Span<'static> {
    let mut text = String::with_capacity(widths.iter().sum::<usize>() * horizontal.len() + widths.len() * 8);
    text.push_str(left);
    for (col, &col_w) in widths.iter().enumerate() {
        if col > 0 {
            text.push_str(joint);
        }
        for _ in 0..col_w + 2 {
            text.push_str(horizontal);
        }
    }
    text.push_str(right);
    Span::styled(text, style)
}

/// The fewest columns a table column is drawn in.
const MIN_COLUMN: usize = 3;

/// The longest word a column is kept wide enough for while others can give way.
const WORD_COLUMNS: usize = 16;

/// The width of each column, given the room their text has together.
///
/// The widest column gives way first, and none goes under its longest word
/// while another still has room to give, so prose wraps before a name breaks.
fn column_widths(natural: Vec<usize>, words: &[usize], budget: usize) -> Vec<usize> {
    let mut widths = natural;
    let mut excess = widths.iter().sum::<usize>().saturating_sub(budget);
    for keep_words in [true, false] {
        while excess > 0 {
            let floor = |col: usize| match words.get(col) {
                Some(word) if keep_words => (*word).clamp(MIN_COLUMN, WORD_COLUMNS),
                _ => MIN_COLUMN,
            };
            let Some((_, widest)) = widths
                .iter_mut()
                .enumerate()
                .filter(|(col, width)| **width > floor(*col))
                .max_by_key(|(_, width)| **width)
            else {
                break;
            };
            *widest -= 1;
            excess -= 1;
        }
    }
    widths
}

/// Render an aligned GFM [`ParsedTable`] within `width` display columns, as a
/// box whose corners and lines come from the glyph preset.
///
/// Text wider than its column wraps inside it, and a line then parts the rows.
/// A pane with no room for every column draws nothing, and the caller shows the
/// source instead.
pub fn render_table_rows(table: &ParsedTable, theme: &Theme, symbols: Symbols, width: u16) -> Vec<Indented> {
    let col_count = table.column_count();
    let total_w = usize::from(width);
    // `│ a │ b │`: one blank inside each side, one line and a blank each side
    // of a column joint.
    let overhead = 4 + 3 * col_count.saturating_sub(1);
    if col_count == 0 || total_w < 8 || total_w < overhead + col_count * MIN_COLUMN {
        return Vec::new();
    }
    let border = symbols.border;
    let joints = Junctions::of(&border);
    let palette = Palette::new(theme, symbols);
    let head_style = Style::default().fg(theme.surface.heading).add_modifier(Modifier::BOLD);
    let body_style = Style::default().fg(theme.transcript.assistant_text);
    let line_style = Style::default().fg(theme.surface.dim);

    let row_text = |cells: &[RawCell], style: Style| -> Vec<Vec<Line<'static>>> {
        (0..col_count)
            .map(|col| {
                cells
                    .get(col)
                    .map_or_else(Vec::new, |cell| cell_lines(&cell.raw, style, &palette))
            })
            .collect()
    };
    let head = row_text(&table.headers, head_style);
    let body: Vec<_> = table.rows.iter().map(|row| row_text(row, body_style)).collect();

    let mut natural = vec![1; col_count];
    let mut words = vec![0; col_count];
    for row in std::iter::once(&head).chain(&body) {
        for (cell, (natural, word)) in row.iter().zip(natural.iter_mut().zip(&mut words)) {
            for line in cell {
                let text: String = line.spans.iter().map(|span| span.content.as_ref()).collect();
                *natural = (*natural).max(wrap::drawn_width(&text));
                *word = text.split_whitespace().map(wrap::drawn_width).fold(*word, usize::max);
            }
        }
    }
    let widths = column_widths(natural, &words, total_w - overhead);

    let edge = |text: &'static str| Span::styled(text, line_style);
    let border_line = |left: &str, joint: &str, right: &str| {
        let span = border_row(left, joint, right, &widths, border.horizontal, line_style);
        Indented::plain(Line::from(vec![span]))
    };
    // The drawn rows of one table row, every cell wrapped into its column.
    let draw = |cells: &[Vec<Line<'static>>]| -> Vec<Indented> {
        let mut columns: Vec<_> = cells
            .iter()
            .zip(&widths)
            .map(|(cell, &width)| {
                cell.iter()
                    .flat_map(|line| wrap::wrap_cell(line, width))
                    .collect::<Vec<_>>()
            })
            .collect();
        let height = columns.iter().map(Vec::len).max().unwrap_or(0).max(1);
        (0..height)
            .map(|at| {
                let mut spans: Vec<Span<'static>> = Vec::with_capacity(col_count * 4 + 2);
                spans.push(edge(border.vertical));
                for (col, (rows, &width)) in columns.iter_mut().zip(&widths).enumerate() {
                    if col > 0 {
                        spans.push(edge(border.vertical));
                    }
                    let (text, used) = rows
                        .get_mut(at)
                        .map_or((Vec::new(), 0), |(line, used)| (std::mem::take(&mut line.spans), *used));
                    let pad = width.saturating_sub(used);
                    let left = match table.alignments.get(col) {
                        Some(ColumnAlign::Right) => pad,
                        Some(ColumnAlign::Center) => pad / 2,
                        Some(ColumnAlign::Left) | None => 0,
                    };
                    spans.push(wrap::padding(1 + left));
                    spans.extend(text);
                    spans.push(wrap::padding(pad - left + 1));
                }
                spans.push(edge(border.vertical));
                Indented::plain(Line::from(spans))
            })
            .collect()
    };

    let mut out = vec![border_line(border.top_left, joints.top, border.top_right)];
    out.extend(draw(&head));
    out.push(border_line(border.tee_left, joints.cross, border.tee_right));
    let drawn: Vec<_> = body.iter().map(|row| draw(row)).collect();
    let parted = drawn.iter().any(|rows| rows.len() > 1);
    for (at, rows) in drawn.into_iter().enumerate() {
        if parted && at > 0 {
            out.push(border_line(border.tee_left, joints.cross, border.tee_right));
        }
        out.extend(rows);
    }
    out.push(border_line(border.bottom_left, joints.bottom, border.bottom_right));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::SymbolPreset;

    fn table(source: &[&str]) -> ParsedTable {
        parse_table(source).expect("a table")
    }

    fn text(rows: Vec<Indented>, width: u16) -> Vec<String> {
        wrap::wrap_rows(rows, width)
            .iter()
            .map(|row| row.spans.iter().map(|span| span.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn a_table_is_a_rounded_box_in_dim_lines_with_a_bold_heading_row() {
        let theme = Theme::default();
        let parsed = table(&["| a | b |", "|---|---|", "| 1 | 2 |"]);
        let rows = render_table_rows(&parsed, &theme, SymbolPreset::Unicode.symbols(), 30);
        let styled = wrap::wrap_rows(rows.clone(), 30);
        assert_eq!(
            text(rows, 30)
                .iter()
                .map(|row| row.trim_end().to_string())
                .collect::<Vec<_>>(),
            vec!["╭───┬───╮", "│ a │ b │", "├───┼───┤", "│ 1 │ 2 │", "╰───┴───╯"]
        );
        assert_eq!(styled[0].spans[0].style.fg, Some(theme.surface.dim));
        let head = styled[1].spans.iter().find(|span| span.content.trim() == "a").unwrap();
        assert_eq!(head.style.fg, Some(theme.surface.heading));
        assert!(head.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn the_ascii_preset_has_only_ascii_structure() {
        let parsed = table(&["| a | b |", "|---|---|", "| 1 | 2 |"]);
        let rows = render_table_rows(&parsed, &Theme::default(), SymbolPreset::Ascii.symbols(), 30);
        let rows = text(rows, 30);
        assert!(rows.iter().all(|row| row.is_ascii()), "{rows:?}");
        assert_eq!(rows[0].trim_end(), "+---+---+");
        assert_eq!(rows[1].trim_end(), "| a | b |");
    }

    #[test]
    fn text_wider_than_its_column_wraps_inside_it_and_a_line_parts_the_rows() {
        let parsed = table(&[
            "| name | qty | note |",
            "|---|--:|---|",
            "| alpha | 1 | a note that is far too long |",
            "| 한글 | 22 | 짧은 설명<br>**둘째** 줄 |",
        ]);
        let rows = text(
            render_table_rows(&parsed, &Theme::default(), SymbolPreset::Unicode.symbols(), 28),
            28,
        );
        assert_eq!(
            rows,
            [
                "╭───────┬─────┬────────────╮",
                "│ name  │ qty │ note       │",
                "├───────┼─────┼────────────┤",
                "│ alpha │   1 │ a note     │",
                "│       │     │ that is    │",
                "│       │     │ far too    │",
                "│       │     │ long       │",
                "├───────┼─────┼────────────┤",
                "│ 한글  │  22 │ 짧은 설명  │",
                "│       │     │ 둘째 줄    │",
                "╰───────┴─────┴────────────╯",
            ]
        );
    }

    #[test]
    fn a_pane_without_room_for_every_column_draws_no_table() {
        let parsed = table(&["| a | b | c | d |", "|---|---|---|---|", "| 1 | 2 | 3 | 4 |"]);
        let symbols = SymbolPreset::Unicode.symbols();
        assert!(render_table_rows(&parsed, &Theme::default(), symbols, 24).is_empty());
        assert!(!render_table_rows(&parsed, &Theme::default(), symbols, 25).is_empty());
    }

    #[test]
    fn table_cells_keep_balanced_link_parens_and_spaced_power_operators() {
        assert_eq!(
            strip_inline_marks("[Rust](https://en.wikipedia.org/wiki/Rust_(programming_language))"),
            ("Rust".to_string(), false)
        );
        assert_eq!(
            strip_inline_marks("[a] and [b](https://e.com)"),
            ("[a] and b".to_string(), false)
        );
        assert_eq!(strip_inline_marks("2 ** 3 ** 4"), ("2 ** 3 ** 4".to_string(), false));
    }

    /// The chart of a table with these two columns after a name, if it gets one.
    fn planned(first: [&str; 3], second: [&str; 3]) -> Option<ChartSpec> {
        let row = |at: usize| format!("| {} | {} |", first[at], second[at]);
        plan_table_chart(&table(&[&row(0), "|---|---|", &row(1), &row(2)]))
    }

    #[test]
    fn numbers_that_name_things_get_no_chart() {
        let names = ["name", "web", "db"];
        for column in [
            ["port", "8080", "5432"],
            ["포트", "8080", "5432"],
            ["PR", "1355", "1357"],
            ["user_id", "48213", "55120"],
            ["userId", "48213", "55120"],
            ["Status code", "404", "500"],
            ["zip", "06236", "04524"],
            ["contact", "01012345678", "01087654321"],
            ["전화번호", "0212345678", "0311234567"],
            ["건국", "1948", "1776"],
            ["Released", "2024", "2025"],
        ] {
            assert!(planned(names, column).is_none(), "{column:?}");
            assert!(planned(column, names).is_none(), "{column:?} first");
        }
        for column in [["requests", "120", "98"], ["PRs", "12", "9"], ["크기", "12 MB", "9 MB"]] {
            assert!(planned(names, column).is_some(), "{column:?}");
        }
        // With no other name the port still names its bar.
        assert!(planned(["port", "8080", "443"], ["requests", "120", "98"]).is_some());
    }

    #[test]
    fn figures_in_ten_thousands_are_read_in_full() {
        for (figure, value, unit) in [
            ("1억 2천만", 120_000_000.0, ""),
            ("9,800만", 98_000_000.0, ""),
            ("940만 명", 9_400_000.0, "명"),
            ("3조 5,000억 원", 3_500_000_000_000.0, "₩"),
            ("₩2만", 20_000.0, "₩"),
            ("1.5만", 15_000.0, ""),
            ("5천", 5_000.0, ""),
            ("1万", 10_000.0, ""),
        ] {
            let ParsedCell::Number(number) = parse_cell(figure) else {
                panic!("{figure} is text");
            };
            assert_eq!((number.value, number.unit.as_str()), (value, unit), "{figure}");
        }
        for text in ["1만 2억", "만", "3만리"] {
            assert!(matches!(parse_cell(text), ParsedCell::Text { .. }), "{text}");
        }
    }
}

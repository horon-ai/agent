//! Terminal chart data model, Markdown table analyzer, planner, fence parser, and renderer.
//!
//! Assistant replies frequently compare measurements in GFM Markdown tables or
//! explicit `chart` code fences. This module owns the typed intermediate model
//! shared by the table analyzer, the chart planner, the fence parser, and the
//! cell renderer, keeping all parsing and layout deterministic and local to `horon-tui`.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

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

/// Render an aligned GFM [`ParsedTable`] within `width` display columns, as a
/// box whose corners and lines come from the glyph preset.
pub fn render_table_rows(table: &ParsedTable, theme: &Theme, symbols: Symbols, width: u16) -> Vec<Indented> {
    let col_count = table.column_count();
    let total_w = usize::from(width);
    if col_count == 0 || total_w < 8 {
        return Vec::new();
    }
    let border = symbols.border;
    let ascii = border == Border::ASCII;
    let joints = Junctions::of(&border);
    // `│ a │ b │`: one blank inside each side, one line and a blank each side
    // of a column joint.
    let overhead = 4 + 3 * col_count.saturating_sub(1);
    let avail = total_w;

    let mut widths: Vec<usize> = (0..col_count)
        .map(|col| {
            let head_w = table.headers.get(col).map_or(1, |c| wrap::drawn_width(&c.text).max(1));
            let cell_w = table
                .rows
                .iter()
                .filter_map(|r| r.get(col))
                .map(|c| wrap::drawn_width(&c.text))
                .max()
                .unwrap_or(1);
            head_w.max(cell_w).max(1)
        })
        .collect();

    let min_col = 3usize;
    if avail > overhead + col_count * min_col {
        let budget = avail - overhead;
        while widths.iter().sum::<usize>() > budget {
            let Some((widest_idx, &widest_val)) = widths.iter().enumerate().max_by_key(|&(_, &w)| w) else {
                break;
            };
            if widest_val <= min_col {
                break;
            }
            if let Some(slot) = widths.get_mut(widest_idx) {
                *slot -= 1;
            }
        }
    } else {
        widths.fill(1.max(avail.saturating_sub(overhead) / col_count.max(1)));
    }

    let mut out = Vec::with_capacity(table.rows.len() + 4);
    let head_style = Style::default().fg(theme.surface.heading).add_modifier(Modifier::BOLD);
    let line_style = Style::default().fg(theme.surface.dim);
    let edge = |text: &'static str| Span::styled(text, line_style);
    let border_line = |left: &str, joint: &str, right: &str| {
        let span = border_row(left, joint, right, &widths, border.horizontal, line_style);
        Indented::plain(render::clamp_line(Line::from(vec![span]), total_w))
    };
    // One row of cells between the sides, `cell(col)` giving each cell's text
    // and style.
    let cells_row = |cell: &dyn Fn(usize) -> (String, Style)| {
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(col_count * 2 + 2);
        spans.push(edge(border.vertical));
        for (col, &col_w) in widths.iter().enumerate() {
            if col > 0 {
                spans.push(edge(border.vertical));
            }
            let (text, style) = cell(col);
            let align = table.alignments.get(col).copied().unwrap_or(ColumnAlign::Left);
            spans.push(Span::raw(" "));
            spans.push(Span::styled(align_cell(&text, col_w, align, ascii), style));
            spans.push(Span::raw(" "));
        }
        spans.push(edge(border.vertical));
        Indented::plain(render::clamp_line(Line::from(spans), total_w))
    };

    out.push(border_line(border.top_left, joints.top, border.top_right));
    out.push(cells_row(&|col| {
        let text = table.headers.get(col).map_or("", |c| c.text.as_str());
        (text.to_string(), head_style)
    }));
    out.push(border_line(border.tee_left, joints.cross, border.tee_right));
    for row in &table.rows {
        out.push(cells_row(&|col| {
            let (text, emphasis) = row.get(col).map_or(("", false), |c| (c.text.as_str(), c.emphasis));
            let style = if emphasis {
                Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.transcript.assistant_text)
            };
            (text.to_string(), style)
        }));
    }
    out.push(border_line(border.bottom_left, joints.bottom, border.bottom_right));
    out
}

fn push_spaces(out: &mut String, count: usize) {
    const SPACES: &str = "                                                                ";
    let mut remaining = count;
    while remaining > 0 {
        let chunk = remaining.min(SPACES.len());
        out.push_str(&SPACES[..chunk]);
        remaining -= chunk;
    }
}

fn align_cell(text: &str, col_w: usize, align: ColumnAlign, ascii: bool) -> String {
    let (trunc, used) = render::truncate_cols(text, col_w, ascii);
    let pad = col_w.saturating_sub(used);
    let mut out = String::with_capacity(trunc.len() + pad);
    match align {
        ColumnAlign::Left => {
            out.push_str(&trunc);
            push_spaces(&mut out, pad);
        }
        ColumnAlign::Right => {
            push_spaces(&mut out, pad);
            out.push_str(&trunc);
        }
        ColumnAlign::Center => {
            let left = pad / 2;
            let right = pad - left;
            push_spaces(&mut out, left);
            out.push_str(&trunc);
            push_spaces(&mut out, right);
        }
    }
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
    fn too_narrow_a_table_cuts_columns_with_the_ellipsis_and_stays_inside_the_pane() {
        let parsed = table(&[
            "| name | note |",
            "|---|---|",
            "| alpha | a note that is far too long |",
        ]);
        let rows = text(
            render_table_rows(&parsed, &Theme::default(), SymbolPreset::Unicode.symbols(), 20),
            20,
        );
        assert!(rows.iter().any(|row| row.contains('…')), "{rows:?}");
        assert!(rows.iter().all(|row| wrap::drawn_width(row) <= 20), "{rows:?}");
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
}

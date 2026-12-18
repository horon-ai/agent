//! Terminal chart data model, Markdown table analyzer, planner, fence parser, and renderer.
//!
//! Assistant replies frequently compare measurements in GFM Markdown tables or
//! explicit `chart` code fences. This module owns the typed intermediate model
//! shared by the table analyzer, the chart planner, the fence parser, and the
//! cell renderer, keeping all parsing and layout deterministic and local to `horon-tui`.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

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

const TABLE_LEAD: usize = 2;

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

/// Render an aligned GFM [`ParsedTable`] within `width` display columns.
pub fn render_table_rows(table: &ParsedTable, theme: &Theme, symbols: Symbols, width: u16) -> Vec<Indented> {
    let col_count = table.column_count();
    let total_w = usize::from(width);
    if col_count == 0 || total_w < 8 {
        return Vec::new();
    }
    let ascii = symbols.bar_full == "#";
    let sep = if ascii { " | " } else { " │ " };
    let rule_ch = if ascii { "-" } else { "─" };
    let cross = if ascii { "-+-" } else { "─┼─" };
    let lead = if total_w >= 24 { TABLE_LEAD } else { 0 };
    let avail = total_w.saturating_sub(lead);
    let overhead = sep.chars().count().saturating_mul(col_count.saturating_sub(1));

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

    let mut out = Vec::with_capacity(table.rows.len() + 2);
    let head_style = Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD);
    let sep_style = Style::default().fg(theme.core.border);

    let mut header_spans = Vec::new();
    if lead > 0 {
        header_spans.push(wrap::padding(lead));
    }
    for (col, &col_w) in widths.iter().enumerate() {
        if col > 0 {
            header_spans.push(Span::styled(sep, sep_style));
        }
        let text = table.headers.get(col).map_or("", |c| c.text.as_str());
        let align = table.alignments.get(col).copied().unwrap_or(ColumnAlign::Left);
        header_spans.push(Span::styled(align_cell(text, col_w, align, ascii), head_style));
    }
    out.push(Indented::plain(render::clamp_line(Line::from(header_spans), total_w)));

    let rule_cap = widths.iter().sum::<usize>() * rule_ch.len() + widths.len().saturating_sub(1) * cross.len();
    let mut rule_str = String::with_capacity(rule_cap);
    for (col, &col_w) in widths.iter().enumerate() {
        if col > 0 {
            rule_str.push_str(cross);
        }
        for _ in 0..col_w {
            rule_str.push_str(rule_ch);
        }
    }
    let mut rule_spans = Vec::new();
    if lead > 0 {
        rule_spans.push(wrap::padding(lead));
    }
    rule_spans.push(Span::styled(rule_str, sep_style));
    out.push(Indented::plain(render::clamp_line(Line::from(rule_spans), total_w)));

    for row in &table.rows {
        let mut row_spans = Vec::new();
        if lead > 0 {
            row_spans.push(wrap::padding(lead));
        }
        for (col, &col_w) in widths.iter().enumerate() {
            if col > 0 {
                row_spans.push(Span::styled(sep, sep_style));
            }
            let (text, emphasis) = row.get(col).map_or(("", false), |c| (c.text.as_str(), c.emphasis));
            let align = table.alignments.get(col).copied().unwrap_or(ColumnAlign::Left);
            let style = if emphasis {
                Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.transcript.assistant_text)
            };
            row_spans.push(Span::styled(align_cell(text, col_w, align, ascii), style));
        }
        out.push(Indented::plain(render::clamp_line(Line::from(row_spans), total_w)));
    }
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

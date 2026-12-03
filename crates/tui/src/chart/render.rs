//! Terminal cell renderer for [`ChartSpec`] and aligned GFM [`ParsedTable`] rows.
//!
//! Renders every chart archetype (`Multiples`, `Paired`, `Grouped`, `Bar`,
//! `Diverging`, `Share`, `Progress`, and `Line`) into `ratatui` [`Indented`]
//! lines using 1/8 Unicode fractional blocks (`▏`..`█`), vertical step blocks
//! (`▁`..`█`), and pure-ASCII fallbacks (`#`, `-`, `|`, `*`) when
//! [`Symbols::bar_full`] is `"#"`. Every emitted line is guaranteed to occupy
//! at most `usize::from(width)` terminal display columns.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use crate::chart::model::{ChartKind, ChartPanel, ChartSeries, ChartSpec, Polarity, ScaleMode};
use crate::chart::plan::{infer_emphasis_polarity, infer_polarity, pick_unique_best};
use crate::theme::{Symbols, Theme};
use crate::wrap::{self, Indented};

/// Narrowest terminal pane width at which charts render instead of falling back.
pub const MIN_CHART_WIDTH: u16 = 18;

/// Minimum inner width (`width - 2`) required to arrange small multiples in two columns.
const TWO_COLUMN_MIN_INNER: usize = 66;

/// Blank columns separating left and right panels in a two-column multiples grid.
const PANEL_GUTTER: usize = 4;

/// Standard left indent when the terminal width has room for it.
const CHART_LEAD: usize = 2;

const HORIZ_BLOCKS: [&str; 8] = ["▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
const VERT_BLOCKS_UNICODE: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
const VERT_BLOCKS_ASCII: [&str; 8] = [".", "_", "-", "=", "+", "*", "#", "@"];

#[derive(Clone, Copy)]
struct Glyphs {
    ascii: bool,
    legend_dot: &'static str,
    zero_tick: &'static str,
    axis_pipe: &'static str,
    track_full: &'static str,
    track_empty: &'static str,
    note_sep: &'static str,
    arrow: &'static str,
}

impl Glyphs {
    fn from_symbols(symbols: Symbols) -> Self {
        let ascii = symbols.bar_full == "#";
        Self {
            ascii,
            legend_dot: if ascii { "*" } else { "●" },
            zero_tick: if ascii { "|" } else { "▏" },
            axis_pipe: if ascii { "|" } else { "│" },
            track_full: if ascii { "#" } else { symbols.bar_full },
            track_empty: if ascii { "-" } else { symbols.bar_empty },
            note_sep: if ascii { " | " } else { " · " },
            arrow: if ascii { " -> " } else { " → " },
        }
    }
}

struct RenderCtx<'a> {
    theme: &'a Theme,
    glyphs: Glyphs,
    total_w: usize,
    lead: usize,
    inner_w: usize,
}

impl<'a> RenderCtx<'a> {
    fn new(theme: &'a Theme, symbols: Symbols, width: u16) -> Option<Self> {
        if width < MIN_CHART_WIDTH {
            return None;
        }
        let total_w = usize::from(width);
        let lead = if total_w >= 24 { CHART_LEAD } else { 0 };
        let inner_w = total_w.saturating_sub(lead);
        (inner_w >= 14).then(|| Self {
            theme,
            glyphs: Glyphs::from_symbols(symbols),
            total_w,
            lead,
            inner_w,
        })
    }

    fn emit(&self, out: &mut Vec<Indented>, mut body: Vec<Span<'static>>) {
        let mut spans = Vec::with_capacity(body.len() + 1);
        if self.lead > 0 && !body.is_empty() {
            spans.push(wrap::padding(self.lead));
        }
        spans.append(&mut body);
        out.push(Indented::plain(clamp_line(Line::from(spans), self.total_w)));
    }
}

/// Series colour from the active [`Theme`], matching `oh-my-pi`'s warm-gold / cyan palette.
pub fn series_color(theme: &Theme, index: usize) -> Color {
    match index % 6 {
        0 => theme.core.warning,
        1 => theme.transcript.user_text,
        2 => theme.core.accent,
        3 => theme.core.success,
        4 => theme.transcript.tool_title,
        _ => theme.core.error,
    }
}

/// Render `spec` into bounded [`Indented`] lines, or `None` when narrow or empty.
pub fn render_chart(spec: &ChartSpec, theme: &Theme, symbols: Symbols, width: u16) -> Option<Vec<Indented>> {
    let ctx = RenderCtx::new(theme, symbols, width)?;
    let body_rows = match spec.kind {
        ChartKind::Multiples => render_multiples(spec, &ctx)?,
        ChartKind::Bar | ChartKind::Paired | ChartKind::Grouped => render_categorical_bars(spec, &ctx)?,
        ChartKind::Diverging => render_diverging(spec, &ctx)?,
        ChartKind::Share => render_share(spec, &ctx)?,
        ChartKind::Progress => render_progress(spec, &ctx)?,
        ChartKind::Line => render_line(spec, &ctx)?,
    };

    let mut out = Vec::with_capacity(body_rows.len() + 3);
    let show_header_legend = spec.kind != ChartKind::Share && spec.legend.len() >= 2;
    render_header_and_legend(spec, &ctx, show_header_legend, &mut out);
    for row in body_rows {
        if row.is_empty() {
            out.push(Indented::plain(Line::default()));
        } else {
            ctx.emit(&mut out, row);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn render_header_and_legend(spec: &ChartSpec, ctx: &RenderCtx<'_>, show_legend: bool, out: &mut Vec<Indented>) {
    let notes_text = if spec.notes.is_empty() && spec.scale == ScaleMode::PerPanel {
        String::new()
    } else {
        spec.notes
            .iter()
            .map(|n| sanitize_inline(n))
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()
            .join(ctx.glyphs.note_sep)
    };

    let legend_items = if show_legend {
        build_legend_items(&spec.legend, ctx)
    } else {
        Vec::new()
    };

    let meta_inline = combine_notes_and_legend(&notes_text, &legend_items, ctx);

    if let Some(raw_title) = &spec.title {
        let clean_title = sanitize_inline(raw_title);
        if !clean_title.is_empty() {
            let title_w = str_cols(&clean_title);
            if let Some((meta_spans, meta_w)) = &meta_inline
                && meta_w > &0
                && title_w + 2 + *meta_w <= ctx.inner_w
            {
                let mut row = styled_title_spans(&clean_title, ctx.inner_w, ctx.theme, ctx.glyphs.ascii).0;
                let gap = ctx.inner_w.saturating_sub(title_w + *meta_w).max(2);
                row.push(wrap::padding(gap));
                row.extend(meta_spans.clone());
                ctx.emit(out, row);
                return;
            }

            let (title_spans, _) = styled_title_spans(&clean_title, ctx.inner_w, ctx.theme, ctx.glyphs.ascii);
            ctx.emit(out, title_spans);
        }
    }

    if let Some((meta_spans, meta_w)) = meta_inline
        && meta_w > 0
    {
        ctx.emit(out, meta_spans);
        return;
    }

    if !notes_text.is_empty() {
        let (trunc_note, _) = truncate_cols(&notes_text, ctx.inner_w, ctx.glyphs.ascii);
        ctx.emit(
            out,
            vec![Span::styled(trunc_note, Style::default().fg(ctx.theme.core.muted))],
        );
    }
    emit_wrapped_items(&legend_items, ctx, out);
}

fn styled_title_spans(title: &str, max_cols: usize, theme: &Theme, ascii: bool) -> (Vec<Span<'static>>, usize) {
    let (truncated, width) = truncate_cols(title, max_cols, ascii);
    let bold_text = Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(theme.core.muted);

    if let Some((winner, rest)) = truncated.split_once(" is best on ") {
        let mut spans = vec![
            Span::styled(winner.to_string(), bold_text),
            Span::styled(" is best on ", muted),
        ];
        push_connector_styled(rest, bold_text, muted, &mut spans);
        return (spans, width);
    }
    (vec![Span::styled(truncated, bold_text)], width)
}

fn push_connector_styled(text: &str, primary: Style, connector: Style, out: &mut Vec<Span<'static>>) {
    if let Some((lhs, rhs)) = text.split_once(", and ") {
        out.push(Span::styled(lhs.to_string(), primary));
        out.push(Span::styled(", and ", connector));
        out.push(Span::styled(rhs.to_string(), primary));
    } else if let Some((lhs, rhs)) = text.split_once(" and ") {
        out.push(Span::styled(lhs.to_string(), primary));
        out.push(Span::styled(" and ", connector));
        out.push(Span::styled(rhs.to_string(), primary));
    } else {
        out.push(Span::styled(text.to_string(), primary));
    }
}

fn build_legend_items(legend: &[String], ctx: &RenderCtx<'_>) -> Vec<(Vec<Span<'static>>, usize)> {
    let max_item_label = ctx.inner_w.saturating_sub(2).max(1);
    legend
        .iter()
        .enumerate()
        .filter_map(|(idx, raw)| {
            let clean = sanitize_inline(raw);
            if clean.is_empty() {
                return None;
            }
            let (label, label_w) = truncate_cols(&clean, max_item_label, ctx.glyphs.ascii);
            let dot_style = Style::default().fg(series_color(ctx.theme, idx));
            let text_style = Style::default().fg(ctx.theme.core.muted);
            let spans = vec![
                Span::styled(ctx.glyphs.legend_dot, dot_style),
                Span::styled(format!(" {label}"), text_style),
            ];
            Some((spans, 2 + label_w))
        })
        .collect()
}

fn combine_notes_and_legend(
    notes_text: &str,
    legend_items: &[(Vec<Span<'static>>, usize)],
    ctx: &RenderCtx<'_>,
) -> Option<(Vec<Span<'static>>, usize)> {
    if notes_text.is_empty() && legend_items.is_empty() {
        return Some((Vec::new(), 0));
    }
    let mut spans = Vec::new();
    let mut used = 0usize;
    if !notes_text.is_empty() {
        let nw = str_cols(notes_text);
        spans.push(Span::styled(
            notes_text.to_string(),
            Style::default().fg(ctx.theme.core.muted),
        ));
        used += nw;
    }
    for (idx, (item_spans, item_w)) in legend_items.iter().enumerate() {
        if used > 0 || idx > 0 {
            spans.push(Span::raw("  "));
            used += 2;
        }
        spans.extend(item_spans.clone());
        used += *item_w;
    }
    (used <= ctx.inner_w).then_some((spans, used))
}

fn emit_wrapped_items(items: &[(Vec<Span<'static>>, usize)], ctx: &RenderCtx<'_>, out: &mut Vec<Indented>) {
    let mut row: Vec<Span<'static>> = Vec::new();
    let mut row_w = 0usize;
    for (item_spans, item_w) in items {
        let sep_w = if row_w == 0 { 0 } else { 2 };
        if row_w > 0 && row_w + sep_w + *item_w > ctx.inner_w {
            ctx.emit(out, std::mem::take(&mut row));
            row_w = 0;
        }
        if row_w > 0 {
            row.push(Span::raw("  "));
            row_w += 2;
        }
        row.extend(item_spans.clone());
        row_w += *item_w;
    }
    if !row.is_empty() {
        ctx.emit(out, row);
    }
}

fn render_multiples(spec: &ChartSpec, ctx: &RenderCtx<'_>) -> Option<Vec<Vec<Span<'static>>>> {
    let valid_panels: Vec<&ChartPanel> = spec
        .panels
        .iter()
        .filter(|p| p.bars.iter().any(|b| b.value.is_finite()))
        .collect();
    if valid_panels.is_empty() {
        return None;
    }

    let two_cols = ctx.inner_w >= TWO_COLUMN_MIN_INNER && valid_panels.len() >= 2;
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();

    if two_cols {
        let col_w = (ctx.inner_w - PANEL_GUTTER) / 2;
        for (pair_idx, pair) in valid_panels.chunks(2).enumerate() {
            if pair_idx > 0 {
                rows.push(Vec::new());
            }
            let left_block = render_panel_block(pair.first().copied()?, col_w, ctx);
            if let Some(&right_panel) = pair.get(1) {
                let right_block = render_panel_block(right_panel, col_w, ctx);
                let height = left_block.len().max(right_block.len());
                for r in 0..height {
                    let (mut line_spans, left_used) = left_block.get(r).cloned().unwrap_or_else(|| (Vec::new(), 0));
                    if left_used < col_w {
                        line_spans.push(wrap::padding(col_w - left_used));
                    }
                    if let Some((right_spans, _)) = right_block.get(r)
                        && !right_spans.is_empty()
                    {
                        line_spans.push(wrap::padding(PANEL_GUTTER));
                        line_spans.extend(right_spans.clone());
                    }
                    rows.push(line_spans);
                }
            } else {
                for (spans, _) in left_block {
                    rows.push(spans);
                }
            }
        }
    } else {
        for (idx, panel) in valid_panels.iter().enumerate() {
            if idx > 0 {
                rows.push(Vec::new());
            }
            for (spans, _) in render_panel_block(panel, ctx.inner_w, ctx) {
                rows.push(spans);
            }
        }
    }

    Some(rows)
}

fn render_panel_block(panel: &ChartPanel, panel_w: usize, ctx: &RenderCtx<'_>) -> Vec<(Vec<Span<'static>>, usize)> {
    let mut block = Vec::with_capacity(panel.bars.len() + 1);
    let (title, title_w) = truncate_cols(&panel.title, panel_w, ctx.glyphs.ascii);
    block.push((
        vec![Span::styled(title, Style::default().fg(ctx.theme.core.text))],
        title_w,
    ));

    let domain_max = panel
        .bars
        .iter()
        .filter(|b| b.value.is_finite())
        .map(|b| b.value.max(0.0))
        .fold(0.0f64, f64::max);

    let natural_suffix_max = panel
        .bars
        .iter()
        .enumerate()
        .map(|(idx, b)| str_cols(&b.text) + if panel.best == Some(idx) { 5 } else { 0 })
        .max()
        .unwrap_or(1);

    let min_bar = if panel_w >= 14 { 4 } else { 2 };
    let suffix_cap = panel_w.saturating_sub(min_bar + 1).max(3);
    let reserved_suffix = natural_suffix_max.min(suffix_cap);
    let max_bar_cells = panel_w.saturating_sub(1 + reserved_suffix).max(1);

    for (bar_idx, bar) in panel.bars.iter().enumerate() {
        if !bar.value.is_finite() {
            continue;
        }
        let color = series_color(ctx.theme, bar.series_index);
        let is_best = panel.best == Some(bar_idx);
        let (bar_span, bar_cols) = render_bar_span(bar.value, domain_max, max_bar_cells, true, color, ctx.glyphs);
        let rem_for_suffix = panel_w.saturating_sub(bar_cols + 1);
        let (suffix_spans, suffix_cols) =
            format_value_suffix(&bar.text, is_best, bar.emphasis, rem_for_suffix, ctx.theme, ctx.glyphs);

        let mut row = Vec::with_capacity(2 + suffix_spans.len());
        let mut used = 0usize;
        if bar_cols > 0 {
            row.push(bar_span);
            used += bar_cols;
        }
        if suffix_cols > 0 {
            row.push(Span::raw(" "));
            used += 1;
            row.extend(suffix_spans);
            used += suffix_cols;
        }
        block.push((row, used));
    }

    block
}

fn render_categorical_bars(spec: &ChartSpec, ctx: &RenderCtx<'_>) -> Option<Vec<Vec<Span<'static>>>> {
    if spec.categories.is_empty() || spec.series.is_empty() {
        return None;
    }
    let finite_count = spec
        .series
        .iter()
        .flat_map(|s| s.points.iter())
        .flatten()
        .filter(|p| p.value.is_finite())
        .count();
    if finite_count == 0 {
        return None;
    }

    let domain_max = spec
        .series
        .iter()
        .flat_map(|s| s.points.iter())
        .flatten()
        .filter(|p| p.value.is_finite())
        .map(|p| p.value.max(0.0))
        .fold(0.0f64, f64::max);

    let max_label_natural = spec.categories.iter().map(|c| str_cols(c)).max().unwrap_or(1).max(1);
    let label_cap = (ctx.inner_w * 2 / 5).clamp(4, 28);
    let label_w = max_label_natural.min(label_cap);

    let natural_suffix = spec
        .series
        .iter()
        .flat_map(|s| {
            s.points
                .iter()
                .enumerate()
                .filter_map(move |(idx, p)| p.as_ref().map(|pt| (idx, pt, s.best == Some(idx))))
        })
        .map(|(_, pt, best)| str_cols(&pt.text) + if best { 5 } else { 0 })
        .max()
        .unwrap_or(1);

    let right_avail = ctx.inner_w.saturating_sub(label_w + 2);
    if right_avail < 5 {
        return None;
    }
    let min_bar = if right_avail >= 10 { 4 } else { 2 };
    let suffix_cap = right_avail.saturating_sub(min_bar + 1).max(2);
    let reserved_suffix = natural_suffix.min(suffix_cap);
    let max_bar_cells = right_avail.saturating_sub(1 + reserved_suffix).max(1);

    let multi_series = spec.series.len() >= 2;
    let row_winners = if multi_series {
        compute_row_winners(spec)
    } else {
        vec![None; spec.categories.len()]
    };

    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    for (cat_idx, cat_raw) in spec.categories.iter().enumerate() {
        let mut drew_cat_header = false;
        for (s_idx, s) in spec.series.iter().enumerate() {
            let Some(Some(pt)) = s.points.get(cat_idx) else {
                continue;
            };
            if !pt.value.is_finite() {
                continue;
            }
            let is_best = if multi_series {
                row_winners.get(cat_idx).copied().flatten() == Some(s_idx)
                    || (row_winners.get(cat_idx).copied().flatten().is_none() && s.best == Some(cat_idx))
            } else {
                s.best == Some(cat_idx)
            };

            let mut row = Vec::new();
            if !drew_cat_header {
                let (cat_str, used_cat) = truncate_cols(cat_raw, label_w, ctx.glyphs.ascii);
                row.push(Span::styled(cat_str, Style::default().fg(ctx.theme.core.text)));
                if used_cat < label_w {
                    row.push(wrap::padding(label_w - used_cat));
                }
                drew_cat_header = true;
            } else {
                row.push(wrap::padding(label_w));
            }
            row.push(Span::raw("  "));

            let color = series_color(ctx.theme, s_idx);
            let (bar_span, bar_cols) = render_bar_span(pt.value, domain_max, max_bar_cells, true, color, ctx.glyphs);
            let rem_suffix = right_avail.saturating_sub(bar_cols + 1);
            let (suffix_spans, suffix_cols) =
                format_value_suffix(&pt.text, is_best, pt.emphasis, rem_suffix, ctx.theme, ctx.glyphs);

            if bar_cols > 0 {
                row.push(bar_span);
            }
            if suffix_cols > 0 {
                row.push(Span::raw(" "));
                row.extend(suffix_spans);
            }
            rows.push(row);
        }
    }

    (!rows.is_empty()).then_some(rows)
}

fn compute_row_winners(spec: &ChartSpec) -> Vec<Option<usize>> {
    let shared_pol = spec.series.iter().find_map(|s| s.polarity);
    spec.categories
        .iter()
        .enumerate()
        .map(|(cat_idx, cat_name)| {
            let pairs: Vec<(f64, bool)> = spec
                .series
                .iter()
                .filter_map(|s| s.points.get(cat_idx).and_then(Option::as_ref))
                .map(|p| (p.value, p.emphasis))
                .collect();
            if pairs.len() < 2 {
                return None;
            }
            let pol = shared_pol
                .or_else(|| infer_polarity(cat_name))
                .or_else(|| infer_emphasis_polarity(&pairs))?;
            let vals: Vec<Option<f64>> = spec
                .series
                .iter()
                .map(|s| s.points.get(cat_idx).and_then(Option::as_ref).map(|p| p.value))
                .collect();
            pick_unique_best(&vals, pol)
        })
        .collect()
}

fn render_diverging(spec: &ChartSpec, ctx: &RenderCtx<'_>) -> Option<Vec<Vec<Span<'static>>>> {
    let primary = spec.series.first()?;
    let domain_abs = primary
        .points
        .iter()
        .flatten()
        .filter(|p| p.value.is_finite())
        .map(|p| p.value.abs())
        .fold(0.0f64, f64::max);
    if domain_abs <= 0.0 || spec.categories.is_empty() {
        return None;
    }

    let max_label = spec.categories.iter().map(|c| str_cols(c)).max().unwrap_or(1).max(1);
    let label_w = max_label.min((ctx.inner_w / 3).clamp(4, 24));
    let natural_suffix = primary
        .points
        .iter()
        .enumerate()
        .filter_map(|(idx, p)| {
            p.as_ref()
                .map(|pt| str_cols(&pt.text) + if primary.best == Some(idx) { 5 } else { 0 })
        })
        .max()
        .unwrap_or(2);

    let right_avail = ctx.inner_w.saturating_sub(label_w + 2);
    if right_avail < 6 {
        return None;
    }
    let suffix_cap = right_avail.saturating_sub(4).max(2);
    let suffix_budget = natural_suffix.min(suffix_cap);
    let track_total = right_avail.saturating_sub(1 + suffix_budget);
    if track_total < 3 {
        return None;
    }
    let left_wing = (track_total - 1) / 2;
    let right_wing = track_total - 1 - left_wing;

    let pos_color = match primary.polarity {
        Some(Polarity::Lower) => ctx.theme.core.warning,
        _ => ctx.theme.core.success,
    };
    let neg_color = match primary.polarity {
        Some(Polarity::Lower) => ctx.theme.core.success,
        _ => ctx.theme.core.error,
    };
    let axis_style = Style::default().fg(ctx.theme.core.border);

    let mut rows = Vec::new();
    for (cat_idx, cat_raw) in spec.categories.iter().enumerate() {
        let Some(Some(pt)) = primary.points.get(cat_idx) else {
            continue;
        };
        if !pt.value.is_finite() {
            continue;
        }
        let is_best = primary.best == Some(cat_idx);
        let mut row = Vec::new();
        let (cat_str, used_cat) = truncate_cols(cat_raw, label_w, ctx.glyphs.ascii);
        row.push(Span::styled(cat_str, Style::default().fg(ctx.theme.core.text)));
        if used_cat < label_w {
            row.push(wrap::padding(label_w - used_cat));
        }
        row.push(Span::raw("  "));

        if pt.value < 0.0 && left_wing > 0 {
            let cells = scaled_full_cells(pt.value.abs(), domain_abs, left_wing);
            if cells < left_wing {
                row.push(wrap::padding(left_wing - cells));
            }
            row.push(Span::styled(
                ctx.glyphs.track_full.repeat(cells),
                Style::default().fg(neg_color),
            ));
            row.push(Span::styled(ctx.glyphs.axis_pipe, axis_style));
            row.push(wrap::padding(right_wing));
        } else if pt.value > 0.0 && right_wing > 0 {
            row.push(wrap::padding(left_wing));
            row.push(Span::styled(ctx.glyphs.axis_pipe, axis_style));
            let (bar_span, bar_cols) = render_bar_span(pt.value, domain_abs, right_wing, false, pos_color, ctx.glyphs);
            row.push(bar_span);
            if bar_cols < right_wing {
                row.push(wrap::padding(right_wing - bar_cols));
            }
        } else {
            row.push(wrap::padding(left_wing));
            row.push(Span::styled(ctx.glyphs.axis_pipe, axis_style));
            row.push(wrap::padding(right_wing));
        }

        let (suffix_spans, suffix_cols) =
            format_value_suffix(&pt.text, is_best, pt.emphasis, suffix_budget, ctx.theme, ctx.glyphs);
        if suffix_cols > 0 {
            row.push(Span::raw(" "));
            row.extend(suffix_spans);
        }
        rows.push(row);
    }

    (!rows.is_empty()).then_some(rows)
}

fn render_share(spec: &ChartSpec, ctx: &RenderCtx<'_>) -> Option<Vec<Vec<Span<'static>>>> {
    let primary = spec.series.first()?;
    let mut slices: Vec<(usize, &str, f64, &str)> = Vec::new();
    for (idx, cat) in spec.categories.iter().enumerate() {
        if let Some(Some(pt)) = primary.points.get(idx)
            && pt.value.is_finite()
            && pt.value >= 0.0
        {
            slices.push((idx, cat.as_str(), pt.value, pt.text.as_str()));
        }
    }
    let total: f64 = slices.iter().map(|s| s.2).sum();
    if slices.is_empty() || total <= 0.0 {
        return None;
    }

    let bar_w = ctx.inner_w.min(68);
    let counts = apportion_cells(&slices, total, bar_w);

    let mut bar_row = Vec::with_capacity(slices.len());
    for ((color_idx, _, _, _), &cells) in slices.iter().zip(&counts) {
        if cells > 0 {
            bar_row.push(Span::styled(
                ctx.glyphs.track_full.repeat(cells),
                Style::default().fg(series_color(ctx.theme, *color_idx)),
            ));
        }
    }

    let mut rows = vec![bar_row];
    let max_item_w = ctx.inner_w.saturating_sub(2).max(4);
    let mut legend_items = Vec::with_capacity(slices.len());
    for &(color_idx, cat, _, val_text) in &slices {
        let val_clean = sanitize_inline(val_text);
        let val_w = str_cols(&val_clean);
        let cat_budget = max_item_w.saturating_sub(val_w + 3).max(1);
        let (cat_trunc, cat_w) = truncate_cols(cat, cat_budget, ctx.glyphs.ascii);
        let item_text = format!(" {cat_trunc} ");
        let item_w = 1 + 1 + cat_w + 1 + val_w;
        if item_w <= ctx.inner_w {
            legend_items.push((
                vec![
                    Span::styled(
                        ctx.glyphs.legend_dot,
                        Style::default().fg(series_color(ctx.theme, color_idx)),
                    ),
                    Span::styled(item_text, Style::default().fg(ctx.theme.core.text)),
                    Span::styled(val_clean, Style::default().fg(ctx.theme.core.muted)),
                ],
                item_w,
            ));
        } else {
            let (fallback, fw) = truncate_cols(&format!("{cat_trunc} {val_clean}"), max_item_w, ctx.glyphs.ascii);
            legend_items.push((
                vec![
                    Span::styled(
                        ctx.glyphs.legend_dot,
                        Style::default().fg(series_color(ctx.theme, color_idx)),
                    ),
                    Span::styled(format!(" {fallback}"), Style::default().fg(ctx.theme.core.muted)),
                ],
                2 + fw,
            ));
        }
    }

    let mut cur_row: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;
    for (spans, iw) in legend_items {
        if cur_w > 0 && cur_w + 2 + iw > ctx.inner_w {
            rows.push(std::mem::take(&mut cur_row));
            cur_w = 0;
        }
        if cur_w > 0 {
            cur_row.push(Span::raw("  "));
            cur_w += 2;
        }
        cur_row.extend(spans);
        cur_w += iw;
    }
    if !cur_row.is_empty() {
        rows.push(cur_row);
    }
    Some(rows)
}

fn apportion_cells(slices: &[(usize, &str, f64, &str)], total: f64, bar_w: usize) -> Vec<usize> {
    let n = slices.len();
    if n == 0 || bar_w == 0 {
        return vec![0; n];
    }
    let mut counts = vec![0usize; n];
    let mut remainders: Vec<(usize, f64)> = Vec::with_capacity(n);
    let mut used = 0usize;
    for (i, &(_, _, val, _)) in slices.iter().enumerate() {
        let exact = (val / total) * (bar_w as f64);
        let floor = exact.floor() as usize;
        counts[i] = floor;
        used += floor;
        remainders.push((i, exact - (floor as f64)));
    }
    remainders.sort_by(|a, b| b.1.total_cmp(&a.1));
    for &(i, _) in remainders.iter().take(bar_w.saturating_sub(used)) {
        counts[i] += 1;
    }
    if bar_w >= n {
        for i in 0..n {
            if slices[i].2 > 0.0
                && counts[i] == 0
                && let Some((donor, _)) = counts
                    .iter()
                    .enumerate()
                    .filter(|&(_, &c)| c > 1)
                    .max_by_key(|&(_, &c)| c)
            {
                counts[donor] -= 1;
                counts[i] = 1;
            }
        }
    }
    counts
}

fn render_progress(spec: &ChartSpec, ctx: &RenderCtx<'_>) -> Option<Vec<Vec<Span<'static>>>> {
    let primary = spec.series.first()?;
    if spec.categories.is_empty() {
        return None;
    }
    let max_label = spec.categories.iter().map(|c| str_cols(c)).max().unwrap_or(1).max(1);
    let label_w = max_label.min((ctx.inner_w * 2 / 5).clamp(4, 26));
    let natural_suffix = primary
        .points
        .iter()
        .enumerate()
        .filter_map(|(idx, p)| {
            p.as_ref()
                .map(|pt| str_cols(&pt.text) + if primary.best == Some(idx) { 5 } else { 0 })
        })
        .max()
        .unwrap_or(3);

    let right_avail = ctx.inner_w.saturating_sub(label_w + 2);
    if right_avail < 5 {
        return None;
    }
    let suffix_budget = natural_suffix.min(right_avail.saturating_sub(4).max(2));
    let track_w = right_avail.saturating_sub(1 + suffix_budget).clamp(3, 36);

    let mut rows = Vec::new();
    for (cat_idx, cat_raw) in spec.categories.iter().enumerate() {
        let Some(Some(pt)) = primary.points.get(cat_idx) else {
            continue;
        };
        if !pt.value.is_finite() {
            continue;
        }
        let is_best = primary.best == Some(cat_idx);
        let pct = pt.value.clamp(0.0, 100.0) / 100.0;
        let filled = ((pct * (track_w as f64)).round() as usize).min(track_w);
        let empty = track_w - filled;
        let fill_color = if pct >= 0.999 {
            ctx.theme.core.success
        } else {
            series_color(ctx.theme, 0)
        };

        let mut row = Vec::new();
        let (cat_str, used_cat) = truncate_cols(cat_raw, label_w, ctx.glyphs.ascii);
        row.push(Span::styled(cat_str, Style::default().fg(ctx.theme.core.text)));
        if used_cat < label_w {
            row.push(wrap::padding(label_w - used_cat));
        }
        row.push(Span::raw("  "));
        if filled > 0 {
            row.push(Span::styled(
                ctx.glyphs.track_full.repeat(filled),
                Style::default().fg(fill_color),
            ));
        }
        if empty > 0 {
            row.push(Span::styled(
                ctx.glyphs.track_empty.repeat(empty),
                Style::default().fg(ctx.theme.core.border),
            ));
        }
        let (suffix_spans, suffix_cols) =
            format_value_suffix(&pt.text, is_best, pt.emphasis, suffix_budget, ctx.theme, ctx.glyphs);
        if suffix_cols > 0 {
            row.push(Span::raw(" "));
            row.extend(suffix_spans);
        }
        rows.push(row);
    }

    (!rows.is_empty()).then_some(rows)
}

fn render_line(spec: &ChartSpec, ctx: &RenderCtx<'_>) -> Option<Vec<Vec<Span<'static>>>> {
    if spec.categories.len() < 2 || spec.series.is_empty() {
        return None;
    }
    let multi = spec.series.len() >= 2;
    let name_w = if multi {
        spec.series
            .iter()
            .map(|s| str_cols(&s.name))
            .max()
            .unwrap_or(1)
            .min((ctx.inner_w / 3).clamp(4, 20))
    } else {
        0
    };
    let prefix_cols = if multi { name_w + 2 } else { 0 };
    let avail_after_prefix = ctx.inner_w.saturating_sub(prefix_cols);
    if avail_after_prefix < 6 {
        return None;
    }

    let step_table = if ctx.glyphs.ascii {
        &VERT_BLOCKS_ASCII
    } else {
        &VERT_BLOCKS_UNICODE
    };

    let mut rows = Vec::new();
    let mut drawn_spark_cols = 0usize;

    for (s_idx, s) in spec.series.iter().enumerate() {
        let finite_pts: Vec<(usize, f64, &str)> = s
            .points
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                p.as_ref()
                    .filter(|pt| pt.value.is_finite())
                    .map(|pt| (i, pt.value, pt.text.as_str()))
            })
            .collect();
        if finite_pts.len() < 2 {
            continue;
        }
        let first_txt = finite_pts.first().map_or("", |p| p.2);
        let last_txt = finite_pts.last().map_or("", |p| p.2);
        let summary_raw = format!("{}{}{} ", first_txt, ctx.glyphs.arrow, last_txt)
            .trim_end()
            .to_string();
        let has_best = s.best.is_some();

        let max_spark = avail_after_prefix.saturating_sub(6).max(2);
        let spark_str = build_sparkline(s, max_spark, step_table);
        let spark_cols = str_cols(&spark_str);
        drawn_spark_cols = drawn_spark_cols.max(spark_cols);

        let mut row = Vec::new();
        if multi {
            let (nm, used_nm) = truncate_cols(&s.name, name_w, ctx.glyphs.ascii);
            row.push(Span::styled(nm, Style::default().fg(ctx.theme.core.text)));
            if used_nm < name_w {
                row.push(wrap::padding(name_w - used_nm));
            }
            row.push(Span::raw("  "));
        }

        row.push(Span::styled(
            spark_str,
            Style::default().fg(series_color(ctx.theme, s_idx)),
        ));

        let rem = avail_after_prefix.saturating_sub(spark_cols + 2);
        if rem >= 3 {
            row.push(Span::raw("  "));
            let badge_w = if has_best && rem >= 8 { 5 } else { 0 };
            let (sum_trunc, _) = truncate_cols(&summary_raw, rem - badge_w, ctx.glyphs.ascii);
            row.push(Span::styled(sum_trunc, Style::default().fg(ctx.theme.core.muted)));
            if badge_w > 0 {
                row.push(Span::styled(" best", Style::default().fg(ctx.theme.core.success)));
            }
        }
        rows.push(row);
    }

    if rows.is_empty() {
        return None;
    }

    if let (Some(first_cat), Some(last_cat)) = (spec.categories.first(), spec.categories.last())
        && drawn_spark_cols >= 2
    {
        let axis_avail = ctx.inner_w.saturating_sub(prefix_cols);
        let half = (axis_avail.saturating_sub(2) / 2).max(1);
        let (left_lbl, lw) = truncate_cols(first_cat, half, ctx.glyphs.ascii);
        let (right_lbl, rw) = truncate_cols(last_cat, axis_avail.saturating_sub(lw + 1), ctx.glyphs.ascii);
        if lw + 1 + rw <= axis_avail {
            let mut axis_row = Vec::new();
            if prefix_cols > 0 {
                axis_row.push(wrap::padding(prefix_cols));
            }
            let span_target = drawn_spark_cols.max(lw + 1 + rw).min(axis_avail);
            axis_row.push(Span::styled(left_lbl, Style::default().fg(ctx.theme.core.muted)));
            let gap = span_target.saturating_sub(lw + rw).max(1);
            axis_row.push(wrap::padding(gap));
            axis_row.push(Span::styled(right_lbl, Style::default().fg(ctx.theme.core.muted)));
            rows.push(axis_row);
        }
    }

    Some(rows)
}

fn build_sparkline(series: &ChartSeries, max_cols: usize, steps: &[&str; 8]) -> String {
    let total_pts = series.points.len();
    let cols = total_pts.min(max_cols).max(1);
    let mut sampled: Vec<Option<f64>> = Vec::with_capacity(cols);

    if total_pts <= max_cols {
        for pt in &series.points {
            sampled.push(pt.as_ref().map(|p| p.value));
        }
    } else {
        for bucket in 0..cols {
            let start = bucket * total_pts / cols;
            let end = ((bucket + 1) * total_pts / cols).max(start + 1).min(total_pts);
            let vals: Vec<f64> = series
                .points
                .get(start..end)
                .into_iter()
                .flatten()
                .flatten()
                .map(|p| p.value)
                .collect();
            if vals.is_empty() {
                sampled.push(None);
            } else {
                sampled.push(Some(vals.iter().sum::<f64>() / (vals.len() as f64)));
            }
        }
    }

    let min_v = sampled.iter().flatten().copied().fold(f64::INFINITY, f64::min);
    let max_v = sampled.iter().flatten().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = max_v - min_v;

    let mut out = String::with_capacity(cols * 3);
    for slot in sampled {
        match slot {
            None => out.push(' '),
            Some(_) if span.abs() <= 1e-12 => out.push_str(steps[3]),
            Some(v) => {
                let norm = ((v - min_v) / span).clamp(0.0, 1.0);
                let idx = ((norm * 7.0).round() as usize).min(7);
                out.push_str(steps[idx]);
            }
        }
    }
    out
}

fn render_bar_span(
    value: f64,
    domain_max: f64,
    max_cells: usize,
    show_zero_tick: bool,
    color: Color,
    glyphs: Glyphs,
) -> (Span<'static>, usize) {
    let style = Style::default().fg(color);
    if max_cells == 0 {
        return (Span::raw(""), 0);
    }
    if value <= 0.0 || domain_max <= 0.0 {
        return if show_zero_tick {
            (Span::styled(glyphs.zero_tick, style), 1)
        } else {
            (Span::raw(""), 0)
        };
    }

    let ratio = (value / domain_max).clamp(0.0, 1.0);
    if glyphs.ascii {
        let cells = ((ratio * (max_cells as f64)).round() as usize).clamp(1, max_cells);
        return (Span::styled(glyphs.track_full.repeat(cells), style), cells);
    }

    let eighths = ((ratio * (max_cells as f64) * 8.0).round() as usize).clamp(1, max_cells * 8);
    let full = eighths / 8;
    let rem = eighths % 8;
    let mut bar = "█".repeat(full);
    let mut cols = full;
    if rem > 0 && full < max_cells {
        bar.push_str(HORIZ_BLOCKS[rem - 1]);
        cols += 1;
    }
    (Span::styled(bar, style), cols)
}

fn scaled_full_cells(magnitude: f64, domain_max: f64, wing: usize) -> usize {
    if wing == 0 || magnitude <= 0.0 || domain_max <= 0.0 {
        return 0;
    }
    let ratio = (magnitude / domain_max).clamp(0.0, 1.0);
    ((ratio * (wing as f64)).round() as usize).clamp(1, wing)
}

fn format_value_suffix(
    raw_text: &str,
    is_best: bool,
    emphasis: bool,
    avail_cols: usize,
    theme: &Theme,
    glyphs: Glyphs,
) -> (Vec<Span<'static>>, usize) {
    if avail_cols == 0 {
        return (Vec::new(), 0);
    }
    let clean = sanitize_inline(raw_text);
    let show_badge = is_best && avail_cols >= 7;
    let badge_cols = if show_badge { 5 } else { 0 };
    let (val_str, val_cols) = truncate_cols(&clean, avail_cols.saturating_sub(badge_cols), glyphs.ascii);
    if val_cols == 0 {
        return (Vec::new(), 0);
    }

    let val_style = if is_best || emphasis {
        Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.core.muted)
    };
    let mut spans = vec![Span::styled(val_str, val_style)];
    let mut used = val_cols;
    if show_badge {
        spans.push(Span::styled(" best", Style::default().fg(theme.core.success)));
        used += 5;
    }
    (spans, used)
}

fn sanitize_inline(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == '\t' {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn str_cols(text: &str) -> usize {
    wrap::drawn_width(text)
}

pub(crate) fn truncate_cols(raw: &str, max_cols: usize, ascii: bool) -> (String, usize) {
    let cleaned = sanitize_inline(raw);
    if max_cols == 0 || cleaned.is_empty() {
        return (String::new(), 0);
    }
    let full_w = str_cols(&cleaned);
    if full_w <= max_cols {
        return (cleaned, full_w);
    }

    let (ellipsis, ell_w) = if ascii { ("...", 3usize) } else { ("…", 1usize) };
    if max_cols <= ell_w {
        if !ascii {
            return ("…".to_string(), 1);
        }
        return take_prefix_cols(&cleaned, max_cols);
    }

    let (mut prefix, _) = take_prefix_cols(&cleaned, max_cols - ell_w);
    let trimmed_len = prefix.trim_end().len();
    prefix.truncate(trimmed_len);
    let prefix_w = str_cols(&prefix);
    prefix.push_str(ellipsis);
    (prefix, prefix_w + ell_w)
}

fn take_prefix_cols(text: &str, budget: usize) -> (String, usize) {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > budget {
            break;
        }
        out.push(ch);
        used += cw;
    }
    (out, used)
}

pub(crate) fn clamp_line(line: Line<'static>, max_cols: usize) -> Line<'static> {
    let total: usize = line.spans.iter().map(|sp| wrap::drawn_width(&sp.content)).sum();
    if total <= max_cols {
        return line;
    }
    let mut remaining = max_cols;
    let mut clamped = Vec::with_capacity(line.spans.len());
    for sp in line.spans {
        if remaining == 0 {
            break;
        }
        let sw = wrap::drawn_width(&sp.content);
        if sw <= remaining {
            remaining -= sw;
            clamped.push(sp);
        } else {
            let (cut, _) = take_prefix_cols(&sp.content, remaining);
            if !cut.is_empty() {
                clamped.push(Span::styled(cut, sp.style));
            }
            break;
        }
    }
    Line {
        style: line.style,
        alignment: line.alignment,
        spans: clamped,
    }
}

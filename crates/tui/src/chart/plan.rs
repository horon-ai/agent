//! Deterministic local chart planner (`oh-my-pi` `autoGraph` style).
//!
//! Turns a [`ParsedTable`] or [`TableAnalysis`] into a [`ChartSpec`] without
//! auxiliary model calls or network traffic. Selects between row-transposed or
//! column-wise small multiples (`scaled per panel`), paired/grouped comparisons,
//! single-series bars, diverging deltas, composition shares, bounded progress
//! tracks, and ordered sequence trend lines, while inferring metric polarity
//! from bilingual keywords and author bold emphasis (`**...**`).

use crate::chart::model::{
    ChartKind, ChartPanel, ChartPoint, ChartSeries, ChartSpec, Dimension, MAX_GROUPED_SERIES, MAX_PANELS, NumberCell,
    PanelBar, ParsedCell, ParsedTable, Polarity, SCALED_PER_PANEL_NOTE, ScaleMode, TableAnalysis,
};
use crate::chart::table::{ColumnAnalysis, ColumnRole, analyze_table};

/// Magnitude spread threshold across metric rows that triggers per-panel scaling.
const ROW_SPREAD_MULTIPLES_RATIO: f64 = 10.0;

/// Magnitude spread threshold across metric columns that triggers per-panel scaling.
const COLUMN_SPREAD_MULTIPLES_RATIO: f64 = 30.0;

/// Maximum categories shown inside a column-wise small-multiples panel.
const MAX_PANEL_BARS: usize = 12;

/// Maximum categories rendered as a single composition share bar.
const MAX_SHARE_CATEGORIES: usize = 8;

/// Minimum fraction of explicitly signed cells to classify a column as diverging.
const DIVERGING_SIGNED_RATIO: f64 = 0.60;

const METRIC_HEADER_LIST: &str = "metric|metrics|measure|measures|stat|stats|indicator|indicators|benchmark|benchmarks|criterion|criteria|item|지표|측정값|측정 항목|측정항목|항목|성능 지표|성능지표|비교 항목|비교항목";

const DELTA_HEADER_LIST: &str = "delta|diff|change|changes|gain|shift|변화|증감|차이";
const LOWER_EN_LIST: &str = "latency|p50|p90|p95|p99|duration|elapsed|runtime|wall|startup|boot|error|errors|err|fail|fails|failure|failures|crash|crashes|miss|misses|timeout|timeouts|memory|mem|rss|heap|alloc|allocs|allocation|allocations|cost|price|size|bytes|footprint|overhead|fsync|fsyncs|retry|retries|regression|regressions|leak|leaks|lag|stall|stalls";
const LOWER_PHRASE_LIST: &str = "error rate|fail rate|failure rate|miss rate|crash rate|timeout rate|drop rate|load time|build time|compile time|response time|wait time";
const LOWER_KO_LIST: &str = "지연|소요|경과|오류|에러|실패|크래시|타임아웃|메모리|비용|가격|크기|용량|재시도|누수|손실률|이탈률|응답시간|실행시간|처리시간|대기시간|로딩시간|빌드시간|시작시간|부팅시간";
const HIGHER_EN_LIST: &str = "throughput|fps|tps|qps|rps|ops|iops|bandwidth|speed|speedup|pass|passed|accuracy|precision|recall|f1|score|scores|hit|hits|exp|xp|efficiency|coverage|uptime|availability|success|rate";
const HIGHER_KO_LIST: &str =
    "경험치|처리량|속도|성공률|통과율|정답률|적중률|점수|효율|커버리지|가동률|가용성|승률|달성률|수율";

/// Analyze `table` and plan an appropriate [`ChartSpec`], or `None` when not chart-worthy.
pub fn plan_table_chart(table: &ParsedTable) -> Option<ChartSpec> {
    let analysis = analyze_table(table);
    plan_chart(&analysis)
}

/// Plan a [`ChartSpec`] from an already-computed [`TableAnalysis`].
pub fn plan_chart(analysis: &TableAnalysis) -> Option<ChartSpec> {
    if analysis.rows.len() < 2 || analysis.measure_columns.is_empty() {
        return None;
    }

    if should_transpose_rows_to_multiples(analysis)
        && let Some(spec) = build_row_transposed_multiples(analysis)
    {
        return Some(spec);
    }

    if should_use_column_multiples(analysis)
        && let Some(spec) = build_column_multiples(analysis)
    {
        return Some(spec);
    }

    build_series_chart(analysis)
}

/// Infer optimization direction from a metric header or row label using bilingual keywords.
pub fn infer_polarity(label: &str) -> Option<Polarity> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let compact_ko: String = lower.chars().filter(|ch| !ch.is_whitespace()).collect();

    if matches!(lower.as_str(), "time" | "시간" | "총 시간" | "전체 시간") {
        return Some(Polarity::Lower);
    }
    if LOWER_PHRASE_LIST.split('|').any(|phrase| lower.contains(phrase))
        || LOWER_KO_LIST.split('|').any(|sub| compact_ko.contains(sub))
    {
        return Some(Polarity::Lower);
    }

    let words: Vec<&str> = lower
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .collect();
    if words.iter().any(|word| LOWER_EN_LIST.split('|').any(|k| k == *word)) {
        return Some(Polarity::Lower);
    }
    if HIGHER_KO_LIST.split('|').any(|sub| compact_ko.contains(sub))
        || words.iter().any(|word| HIGHER_EN_LIST.split('|').any(|k| k == *word))
    {
        return Some(Polarity::Higher);
    }
    None
}

/// Infer polarity from bold emphasis (`**...**`) when keywords leave a metric neutral.
///
/// Fires only when at least two distinct values exist and **exactly one** item
/// carries `emphasis == true` at the strict unique maximum (`Higher`) or minimum (`Lower`).
pub fn infer_emphasis_polarity(items: &[(f64, bool)]) -> Option<Polarity> {
    if !has_variation_slice(items) {
        return None;
    }
    let mut emphasized: Option<f64> = None;
    for &(value, emp) in items {
        if emp {
            if emphasized.is_some() {
                return None;
            }
            emphasized = Some(value);
        }
    }
    let target = emphasized?;
    let max_val = items.iter().map(|(v, _)| *v).fold(f64::NEG_INFINITY, f64::max);
    let min_val = items.iter().map(|(v, _)| *v).fold(f64::INFINITY, f64::min);
    let max_count = items.iter().filter(|(v, _)| (*v - max_val).abs() <= 1e-12).count();
    let min_count = items.iter().filter(|(v, _)| (*v - min_val).abs() <= 1e-12).count();

    if (target - max_val).abs() <= 1e-12 && max_count == 1 {
        Some(Polarity::Higher)
    } else if (target - min_val).abs() <= 1e-12 && min_count == 1 {
        Some(Polarity::Lower)
    } else {
        None
    }
}

/// Pick the unique winning index under `polarity`, returning `None` on ties or flat data.
pub fn pick_unique_best(values: &[Option<f64>], polarity: Polarity) -> Option<usize> {
    let mut finite_vals = values.iter().flatten().copied();
    let first = finite_vals.next()?;
    let (mut min_v, mut max_v) = (first, first);
    for v in finite_vals {
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    if (max_v - min_v).abs() <= 1e-12 {
        return None;
    }

    let mut best_idx: Option<usize> = None;
    let mut best_val = 0.0f64;
    let mut tied = false;
    for (idx, slot) in values.iter().enumerate() {
        let Some(val) = *slot else { continue };
        match best_idx {
            None => {
                best_idx = Some(idx);
                best_val = val;
            }
            Some(_) if (val - best_val).abs() <= 1e-12 => {
                tied = true;
            }
            Some(_) if polarity.is_better(val, best_val) => {
                best_idx = Some(idx);
                best_val = val;
                tied = false;
            }
            Some(_) => {}
        }
    }
    (!tied).then_some(best_idx).flatten()
}

/// Format an `oh-my-pi` sweep headline when one contender strictly leads on `>= 2` measures.
pub fn format_sweep_title(winner: &str, won_measures: &[String], total_measures: usize) -> Option<String> {
    match won_measures {
        [m1, m2] => Some(format!("{winner} is best on {m1} and {m2}")),
        [m1, m2, m3] => Some(format!("{winner} is best on {m1}, {m2}, and {m3}")),
        many if many.len() >= 4 && many.len() == total_measures => {
            Some(format!("{winner} is best on all {total_measures} measures"))
        }
        many if many.len() >= 4 => Some(format!(
            "{winner} is best on {} of {total_measures} measures",
            many.len()
        )),
        _ => None,
    }
}

/// Populate `polarity`, `best`, and sweep `title` across a `Multiples` chart's panels.
pub fn finalize_multiples_metadata(spec: &mut ChartSpec) {
    for panel in &mut spec.panels {
        if panel.polarity.is_none() {
            let pairs: Vec<(f64, bool)> = panel.bars.iter().map(|b| (b.value, b.emphasis)).collect();
            panel.polarity = infer_polarity(&panel.title).or_else(|| infer_emphasis_polarity(&pairs));
        }
        if let Some(polarity) = panel.polarity {
            let values: Vec<Option<f64>> = panel.bars.iter().map(|b| Some(b.value)).collect();
            panel.best = pick_unique_best(&values, polarity);
        } else {
            panel.best = None;
        }
    }

    if spec.title.is_none() && !spec.legend.is_empty() {
        let mut wins_by_alt: Vec<Vec<String>> = vec![Vec::new(); spec.legend.len()];
        for panel in &spec.panels {
            if let Some(best_bar_idx) = panel.best
                && let Some(bar) = panel.bars.get(best_bar_idx)
                && let Some(bucket) = wins_by_alt.get_mut(bar.series_index)
            {
                bucket.push(panel.title.clone());
            }
        }
        spec.title = pick_strict_leader(&spec.legend, &wins_by_alt, spec.panels.len());
    }
}

fn pick_strict_leader(names: &[String], wins: &[Vec<String>], total_measures: usize) -> Option<String> {
    let max_wins = wins.iter().map(Vec::len).max().unwrap_or(0);
    if max_wins < 2 {
        return None;
    }
    let leaders: Vec<usize> = wins
        .iter()
        .enumerate()
        .filter(|(_, w)| w.len() == max_wins)
        .map(|(idx, _)| idx)
        .collect();
    if leaders.len() != 1 {
        return None;
    }
    let winner_idx = *leaders.first()?;
    format_sweep_title(names.get(winner_idx)?, wins.get(winner_idx)?, total_measures)
}

fn should_transpose_rows_to_multiples(analysis: &TableAnalysis) -> bool {
    if analysis.measure_columns.len() < 2 || analysis.measure_columns.len() > MAX_PANELS {
        return false;
    }
    let Some(label_col) = primary_label_column(analysis) else {
        return false;
    };
    let label_header = analysis
        .columns
        .get(label_col)
        .map_or("", |c| c.name.as_str())
        .trim()
        .to_ascii_lowercase();

    let compatible_rows: Vec<RowProfile> = analysis
        .rows
        .iter()
        .filter_map(|&row_idx| inspect_metric_row(analysis, row_idx))
        .collect();
    if compatible_rows.len() < 2 {
        return false;
    }

    if analysis.any_mixed_column {
        return true;
    }
    if analysis.rows.len() > MAX_PANELS {
        return false;
    }

    let header_names_metrics = is_metric_header(&label_header);
    let cols_are_rivalry = analysis.measure_columns.len() == 2 && {
        let left = col_name(analysis, analysis.measure_columns.first().copied());
        let right = col_name(analysis, analysis.measure_columns.get(1).copied());
        is_condition_pair(left, right)
    };
    if !header_names_metrics && !cols_are_rivalry {
        return false;
    }

    let distinct_units = {
        let first = compatible_rows.first().map(|r| (r.dim, r.unit.as_str()));
        compatible_rows.iter().any(|r| Some((r.dim, r.unit.as_str())) != first)
    };
    let spread = magnitude_spread(compatible_rows.iter().map(|r| r.max_abs));
    let opposite_polarities = has_conflicting_polarities(compatible_rows.iter().filter_map(|r| r.polarity));

    distinct_units || spread >= ROW_SPREAD_MULTIPLES_RATIO || opposite_polarities
}

struct RowProfile {
    row_idx: usize,
    label: String,
    dim: Dimension,
    unit: String,
    max_abs: f64,
    polarity: Option<Polarity>,
}

fn inspect_metric_row(analysis: &TableAnalysis, row_idx: usize) -> Option<RowProfile> {
    let row = analysis.cells.get(row_idx)?;
    let label = row_category_label(analysis, row_idx);
    let mut signature: Option<(Dimension, String)> = None;
    let mut max_abs = 0.0f64;
    let mut count = 0usize;
    let mut pairs = Vec::with_capacity(analysis.measure_columns.len());

    for &col_idx in &analysis.measure_columns {
        let Some(ParsedCell::Number(num)) = row.get(col_idx) else {
            continue;
        };
        count += 1;
        max_abs = max_abs.max(num.value.abs());
        pairs.push((num.value, num.emphasis));

        let is_bare_zero = num.value == 0.0 && num.dim == Dimension::Count && num.unit.is_empty();
        if !is_bare_zero {
            match &signature {
                None => signature = Some((num.dim, num.unit.clone())),
                Some((dim, unit)) if *dim != num.dim || unit != &num.unit => return None,
                Some(_) => {}
            }
        }
    }

    if count < 2 {
        return None;
    }
    let (dim, unit) = signature.unwrap_or((Dimension::Count, String::new()));
    let polarity = infer_polarity(&label).or_else(|| infer_emphasis_polarity(&pairs));
    Some(RowProfile {
        row_idx,
        label,
        dim,
        unit,
        max_abs,
        polarity,
    })
}

fn build_row_transposed_multiples(analysis: &TableAnalysis) -> Option<ChartSpec> {
    let legend: Vec<String> = analysis
        .measure_columns
        .iter()
        .enumerate()
        .map(|(idx, &col_idx)| {
            let name = col_name(analysis, Some(col_idx));
            if name.is_empty() {
                format!("Series {}", idx + 1)
            } else {
                name.to_string()
            }
        })
        .collect();

    let mut panels = Vec::new();
    for &row_idx in &analysis.rows {
        if panels.len() >= MAX_PANELS {
            break;
        }
        let Some(profile) = inspect_metric_row(analysis, row_idx) else {
            continue;
        };
        let Some(row) = analysis.cells.get(profile.row_idx) else {
            continue;
        };
        let mut panel = ChartPanel::new(profile.label);
        panel.polarity = profile.polarity;
        for (series_idx, &col_idx) in analysis.measure_columns.iter().enumerate() {
            if let Some(ParsedCell::Number(num)) = row.get(col_idx)
                && let Some(series_name) = legend.get(series_idx)
            {
                panel.bars.push(PanelBar::new(
                    series_idx,
                    series_name.clone(),
                    num.value,
                    display_number_text(num),
                    num.emphasis,
                ));
            }
        }
        if panel.bars.len() >= 2 {
            panels.push(panel);
        }
    }

    if panels.len() < 2 || !panels.iter().any(panel_has_variation) {
        return None;
    }

    let mut spec = ChartSpec::new(ChartKind::Multiples);
    spec.scale = ScaleMode::PerPanel;
    spec.notes.push(SCALED_PER_PANEL_NOTE.to_string());
    spec.legend = legend;
    spec.panels = panels;
    finalize_multiples_metadata(&mut spec);
    Some(spec)
}

fn should_use_column_multiples(analysis: &TableAnalysis) -> bool {
    if analysis.measure_columns.len() < 2 || analysis.rows.len() > MAX_PANEL_BARS {
        return false;
    }
    let measure_cols: Vec<&ColumnAnalysis> = analysis
        .measure_columns
        .iter()
        .filter_map(|&idx| analysis.columns.get(idx))
        .filter(|col| !col.mixed && col.numeric_count >= 2)
        .collect();
    if measure_cols.len() < 2 {
        return false;
    }
    if measure_cols.len() > MAX_GROUPED_SERIES {
        return true;
    }

    let first_sig = measure_cols.first().map(|c| (c.dim, c.unit.as_str()));
    if measure_cols.iter().any(|c| Some((c.dim, c.unit.as_str())) != first_sig) {
        return true;
    }

    let col_peaks = measure_cols.iter().map(|col| column_max_abs(analysis, col.index));
    magnitude_spread(col_peaks) >= COLUMN_SPREAD_MULTIPLES_RATIO
}

fn build_column_multiples(analysis: &TableAnalysis) -> Option<ChartSpec> {
    let categories: Vec<String> = analysis
        .rows
        .iter()
        .map(|&row_idx| row_category_label(analysis, row_idx))
        .collect();

    let mut panels = Vec::new();
    for &col_idx in &analysis.measure_columns {
        if panels.len() >= MAX_PANELS {
            break;
        }
        let Some(col_meta) = analysis.columns.get(col_idx) else {
            continue;
        };
        if col_meta.mixed {
            continue;
        }
        let title = if col_meta.name.is_empty() {
            format!("Measure {}", panels.len() + 1)
        } else {
            col_meta.name.clone()
        };
        let mut panel = ChartPanel::new(title);
        for (cat_pos, &row_idx) in analysis.rows.iter().enumerate() {
            if let Some(ParsedCell::Number(num)) = analysis.cells.get(row_idx).and_then(|r| r.get(col_idx))
                && let Some(cat_name) = categories.get(cat_pos)
            {
                panel.bars.push(PanelBar::new(
                    cat_pos,
                    cat_name.clone(),
                    num.value,
                    display_number_text(num),
                    num.emphasis,
                ));
            }
        }
        if panel.bars.len() >= 2 {
            panels.push(panel);
        }
    }

    if panels.len() < 2 || !panels.iter().any(panel_has_variation) {
        return None;
    }

    let mut spec = ChartSpec::new(ChartKind::Multiples);
    spec.scale = ScaleMode::PerPanel;
    spec.notes.push(SCALED_PER_PANEL_NOTE.to_string());
    spec.legend = categories;
    spec.panels = panels;
    finalize_multiples_metadata(&mut spec);
    Some(spec)
}

fn build_series_chart(analysis: &TableAnalysis) -> Option<ChartSpec> {
    let usable_cols: Vec<&ColumnAnalysis> = analysis
        .measure_columns
        .iter()
        .filter_map(|&idx| analysis.columns.get(idx))
        .filter(|col| !col.mixed && col.numeric_count >= 2)
        .take(MAX_GROUPED_SERIES)
        .collect();
    let first_col = *usable_cols.first()?;
    let target_dim = first_col.dim?;
    let target_unit = first_col.unit.as_str();
    if usable_cols
        .iter()
        .any(|c| c.dim != Some(target_dim) || c.unit != target_unit)
    {
        return None;
    }

    let categories: Vec<String> = analysis
        .rows
        .iter()
        .map(|&row_idx| row_category_label(analysis, row_idx))
        .collect();
    if categories.len() < 2 {
        return None;
    }

    let mut series_list = Vec::with_capacity(usable_cols.len());
    for (pos, col) in usable_cols.iter().enumerate() {
        let name = if col.name.is_empty() {
            format!("Series {}", pos + 1)
        } else {
            col.name.clone()
        };
        let mut series = ChartSeries::new(name, target_dim, col.unit.clone());
        for &row_idx in &analysis.rows {
            let point = match analysis.cells.get(row_idx).and_then(|r| r.get(col.index)) {
                Some(ParsedCell::Number(num)) => {
                    Some(ChartPoint::new(num.value, display_number_text(num), num.emphasis))
                }
                _ => None,
            };
            series.points.push(point);
        }
        series_list.push(series);
    }

    if !series_list.iter().any(series_has_variation) {
        return None;
    }

    let kind = select_series_kind(analysis, &usable_cols, &categories, &series_list);
    let mut spec = ChartSpec::new(kind);
    spec.categories = categories;
    spec.legend = series_list.iter().map(|s| s.name.clone()).collect();
    spec.series = series_list;
    finalize_series_metadata(&mut spec);
    Some(spec)
}

/// Populate `polarity`, `best`, and sweep `title` on a `series`-based [`ChartSpec`].
pub fn finalize_series_metadata(spec: &mut ChartSpec) {
    if spec.kind == ChartKind::Share {
        return;
    }
    for series in &mut spec.series {
        if series.polarity.is_none() {
            let pairs: Vec<(f64, bool)> = series
                .points
                .iter()
                .flatten()
                .map(|pt| (pt.value, pt.emphasis))
                .collect();
            series.polarity = infer_polarity(&series.name)
                .or_else(|| infer_emphasis_polarity(&pairs))
                .or_else(|| (series.dim == Dimension::Score).then_some(Polarity::Higher));
        }
        if let Some(polarity) = series.polarity {
            let values: Vec<Option<f64>> = series.points.iter().map(|pt| pt.as_ref().map(|p| p.value)).collect();
            series.best = pick_unique_best(&values, polarity);
        } else {
            series.best = None;
        }
    }

    if spec.title.is_none() && spec.series.len() >= 2 {
        spec.title = compute_series_sweep_title(spec);
    }
}

fn compute_series_sweep_title(spec: &ChartSpec) -> Option<String> {
    let mut wins_by_cat: Vec<Vec<String>> = vec![Vec::new(); spec.categories.len()];
    for series in &spec.series {
        if let Some(cat_idx) = series.best
            && let Some(bucket) = wins_by_cat.get_mut(cat_idx)
        {
            bucket.push(series.name.clone());
        }
    }
    if let Some(title) = pick_strict_leader(&spec.categories, &wins_by_cat, spec.series.len()) {
        return Some(title);
    }

    let series_names: Vec<String> = spec.series.iter().map(|s| s.name.clone()).collect();
    let shared_polarity = spec.series.iter().find_map(|s| s.polarity);
    let mut wins_by_series: Vec<Vec<String>> = vec![Vec::new(); spec.series.len()];
    for (cat_idx, cat_name) in spec.categories.iter().enumerate() {
        let row_points: Vec<(f64, bool)> = spec
            .series
            .iter()
            .filter_map(|s| s.points.get(cat_idx).and_then(Option::as_ref))
            .map(|pt| (pt.value, pt.emphasis))
            .collect();
        if row_points.len() < 2 {
            continue;
        }
        let row_pol = shared_polarity
            .or_else(|| infer_polarity(cat_name))
            .or_else(|| infer_emphasis_polarity(&row_points));
        let Some(polarity) = row_pol else { continue };
        let values: Vec<Option<f64>> = spec
            .series
            .iter()
            .map(|s| s.points.get(cat_idx).and_then(Option::as_ref).map(|p| p.value))
            .collect();
        if let Some(win_series) = pick_unique_best(&values, polarity)
            && let Some(bucket) = wins_by_series.get_mut(win_series)
        {
            bucket.push(cat_name.clone());
        }
    }
    pick_strict_leader(&series_names, &wins_by_series, spec.categories.len())
}

fn select_series_kind(
    analysis: &TableAnalysis,
    cols: &[&ColumnAnalysis],
    categories: &[String],
    series: &[ChartSeries],
) -> ChartKind {
    if cols.len() == 1
        && let (Some(col), Some(only)) = (cols.first(), series.first())
    {
        if col.dim == Some(Dimension::Score) {
            return ChartKind::Progress;
        }
        if is_diverging_column(analysis, col) {
            return ChartKind::Diverging;
        }
        if is_share_series(col, only, categories.len()) {
            return ChartKind::Share;
        }
    }

    if (1..=3).contains(&cols.len()) && categories.len() >= 4 && is_ordered_axis(analysis, categories) {
        return ChartKind::Line;
    }

    if cols.len() == 2
        && let (Some(left), Some(right)) = (cols.first(), cols.get(1))
        && is_condition_pair(&left.name, &right.name)
    {
        return ChartKind::Paired;
    }

    if cols.len() >= 2 {
        ChartKind::Grouped
    } else {
        ChartKind::Bar
    }
}

fn is_diverging_column(analysis: &TableAnalysis, col: &ColumnAnalysis) -> bool {
    if !col.has_negative || col.numeric_count == 0 {
        return false;
    }
    let signed_count = analysis
        .rows
        .iter()
        .filter(|&&row_idx| {
            matches!(
                analysis.cells.get(row_idx).and_then(|r| r.get(col.index)),
                Some(ParsedCell::Number(num)) if num.signed || num.value < 0.0
            )
        })
        .count();
    let signed_ratio = (signed_count as f64) / (col.numeric_count as f64);
    signed_ratio >= DIVERGING_SIGNED_RATIO || is_delta_header(&col.name)
}

fn is_delta_header(name: &str) -> bool {
    if name.contains('Δ') || name.contains("±") {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    DELTA_HEADER_LIST.split('|').any(|word| lower.contains(word))
}

fn is_share_series(col: &ColumnAnalysis, series: &ChartSeries, category_count: usize) -> bool {
    if col.dim != Some(Dimension::Percent)
        || col.unit != "%"
        || col.has_negative
        || !(2..=MAX_SHARE_CATEGORIES).contains(&category_count)
        || series.points.iter().any(Option::is_none)
    {
        return false;
    }
    let sum: f64 = series.points.iter().flatten().map(|pt| pt.value).sum();
    (97.0..=103.0).contains(&sum)
}

fn is_ordered_axis(analysis: &TableAnalysis, categories: &[String]) -> bool {
    if let Some(label_col) = analysis.label_column
        && analysis
            .columns
            .get(label_col)
            .is_some_and(|col| col.role == ColumnRole::Sequence)
    {
        return true;
    }
    categories.iter().all(|cat| looks_like_ordered_label(cat))
}

fn looks_like_ordered_label(label: &str) -> bool {
    let trimmed = label.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(ver) = lower.strip_prefix('v')
        && ver.chars().next().is_some_and(|c| c.is_ascii_digit())
        && ver.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-')
    {
        return true;
    }
    if trimmed.len() >= 7
        && trimmed.get(..4).is_some_and(|y| y.bytes().all(|b| b.is_ascii_digit()))
        && matches!(trimmed.as_bytes().get(4), Some(b'-' | b'/'))
        && trimmed.get(5..7).is_some_and(|m| m.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    for prefix in [
        "run ", "step ", "day ", "week ", "round ", "epoch ", "iter ", "phase ", "turn ", "build ", "q1", "q2", "q3",
        "q4",
    ] {
        if let Some(rest) = lower.strip_prefix(prefix)
            && (rest.is_empty() || rest.trim().bytes().all(|b| b.is_ascii_digit()))
        {
            return true;
        }
    }
    false
}

/// Whether two column headers form a before/after or baseline/candidate comparison pair.
pub fn is_condition_pair(left: &str, right: &str) -> bool {
    let a = normalize_condition_header(left);
    let b = normalize_condition_header(right);
    if a.is_empty() || b.is_empty() || a == b {
        return false;
    }
    let matches_forward = |x: &str, y: &str| -> bool {
        matches!(
            (x, y),
            ("before", "after")
                | ("old", "new")
                | ("baseline", "candidate")
                | ("baseline", "current")
                | ("baseline", "new")
                | ("baseline", "optimized")
                | ("baseline", "after")
                | ("base", "head")
                | ("base", "candidate")
                | ("control", "treatment")
                | ("prev", "next")
                | ("previous", "current")
                | ("전", "후")
                | ("이전", "이후")
        ) || (x.ends_with('전') && y.ends_with('후'))
            || (has_ascii_word(x, "before") && has_ascii_word(y, "after"))
            || (has_ascii_word(x, "old") && has_ascii_word(y, "new"))
            || (has_ascii_word(x, "baseline") && has_ascii_word(y, "candidate"))
    };
    matches_forward(&a, &b) || matches_forward(&b, &a)
}

fn normalize_condition_header(raw: &str) -> String {
    let trimmed = raw.trim();
    let base = match trimmed.strip_suffix(')').and_then(|s| s.rfind('(')) {
        Some(open) if open > 0 => trimmed.get(..open).unwrap_or(trimmed).trim(),
        _ => trimmed,
    };
    base.to_ascii_lowercase()
}

fn has_ascii_word(haystack: &str, needle: &str) -> bool {
    haystack
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|tok| tok == needle)
}

fn is_metric_header(lower_trimmed: &str) -> bool {
    !lower_trimmed.is_empty() && METRIC_HEADER_LIST.split('|').any(|item| item == lower_trimmed)
}

fn primary_label_column(analysis: &TableAnalysis) -> Option<usize> {
    analysis
        .label_column
        .or_else(|| analysis.columns.iter().position(|col| col.role == ColumnRole::Index))
}

fn row_category_label(analysis: &TableAnalysis, row_idx: usize) -> String {
    if let Some(col_idx) = primary_label_column(analysis)
        && let Some(cell) = analysis.cells.get(row_idx).and_then(|r| r.get(col_idx))
    {
        let text = match cell {
            ParsedCell::Text { text, .. } | ParsedCell::Missing { text } => text.trim(),
            ParsedCell::Number(num) => num.text.trim(),
        };
        if !text.is_empty() {
            return text.to_string();
        }
    }
    format!("Row {}", row_idx + 1)
}

fn col_name(analysis: &TableAnalysis, col_idx: Option<usize>) -> &str {
    col_idx
        .and_then(|idx| analysis.columns.get(idx))
        .map_or("", |c| c.name.trim())
}

fn display_number_text(num: &NumberCell) -> String {
    if num.figure.is_empty() {
        num.text.clone()
    } else {
        num.figure.clone()
    }
}

fn column_max_abs(analysis: &TableAnalysis, col_idx: usize) -> f64 {
    analysis
        .rows
        .iter()
        .filter_map(
            |&row_idx| match analysis.cells.get(row_idx).and_then(|r| r.get(col_idx)) {
                Some(ParsedCell::Number(num)) => Some(num.value.abs()),
                _ => None,
            },
        )
        .fold(0.0f64, f64::max)
}

fn magnitude_spread(values: impl Iterator<Item = f64>) -> f64 {
    let mut min_pos = f64::INFINITY;
    let mut max_pos = 0.0f64;
    for v in values {
        if v > 0.0 && v.is_finite() {
            min_pos = min_pos.min(v);
            max_pos = max_pos.max(v);
        }
    }
    if min_pos.is_finite() && min_pos > 0.0 && max_pos >= min_pos {
        max_pos / min_pos
    } else {
        1.0
    }
}

fn has_conflicting_polarities(mut iter: impl Iterator<Item = Polarity>) -> bool {
    let Some(first) = iter.next() else {
        return false;
    };
    iter.any(|pol| pol != first)
}

fn has_variation_slice(items: &[(f64, bool)]) -> bool {
    let Some(&(first, _)) = items.first() else {
        return false;
    };
    items.iter().any(|&(v, _)| (v - first).abs() > 1e-12)
}

fn panel_has_variation(panel: &ChartPanel) -> bool {
    let Some(first) = panel.bars.first().map(|b| b.value) else {
        return false;
    };
    panel.bars.iter().any(|b| (b.value - first).abs() > 1e-12)
}

fn series_has_variation(series: &ChartSeries) -> bool {
    let mut vals = series.points.iter().flatten().map(|pt| pt.value);
    let Some(first) = vals.next() else {
        return false;
    };
    vals.any(|v| (v - first).abs() > 1e-12)
}

#[cfg(test)]
mod happy {
    use super::*;
    use crate::chart::table::parse_table;

    fn plan_lines(lines: &[&str]) -> Option<ChartSpec> {
        let table = parse_table(lines)?;
        plan_table_chart(&table)
    }

    #[test]
    fn transposes_mixed_before_after_metrics_into_scaled_multiples_with_emphasis_polarity_and_sweep_title() {
        let spec = plan_lines(&[
            "| 지표 | 반영 전 | 반영 후 |",
            "| --- | ---: | ---: |",
            "| 분당 경험치 | 103,369 | **355,108** |",
            "| 맵 아래쪽 장식 발판에 있던 시간 | 54% | **0%** |",
            "| 사다리·줄 위에 있던 시간 | 12% | 22% |",
            "| 맞은 횟수 | 20 | 24 |",
        ]);
        assert!(spec.is_some());
        let Some(chart) = spec else { return };
        assert_eq!(chart.kind, ChartKind::Multiples);
        assert_eq!(chart.scale, ScaleMode::PerPanel);
        assert_eq!(chart.notes, vec!["scaled per panel".to_string()]);
        assert_eq!(chart.legend, vec!["반영 전".to_string(), "반영 후".to_string()]);
        assert_eq!(
            chart.title.as_deref(),
            Some("반영 후 is best on 분당 경험치 and 맵 아래쪽 장식 발판에 있던 시간")
        );
        assert_eq!(chart.panels.len(), 4);
        assert_eq!(
            (chart.panels[0].polarity, chart.panels[0].best),
            (Some(Polarity::Higher), Some(1))
        );
        assert_eq!(
            (chart.panels[1].polarity, chart.panels[1].best),
            (Some(Polarity::Lower), Some(1))
        );
        assert_eq!((chart.panels[2].polarity, chart.panels[2].best), (None, None));
        assert_eq!((chart.panels[3].polarity, chart.panels[3].best), (None, None));
    }

    #[test]
    fn plans_column_multiples_when_columns_carry_incompatible_dimensions_and_computes_three_way_sweep() {
        let spec = plan_lines(&[
            "| Engine | Throughput | Latency | Error rate |",
            "| --- | ---: | ---: | ---: |",
            "| horon | 240 tok/s | 12.5 ms | 0.2% |",
            "| rival | 150 tok/s | 31.0 ms | 1.8% |",
        ]);
        assert!(spec.is_some());
        let Some(chart) = spec else { return };
        assert_eq!(chart.kind, ChartKind::Multiples);
        assert_eq!(chart.scale, ScaleMode::PerPanel);
        assert_eq!(chart.legend, vec!["horon".to_string(), "rival".to_string()]);
        assert_eq!(
            chart.title.as_deref(),
            Some("horon is best on Throughput, Latency, and Error rate")
        );
        assert_eq!(chart.panels[0].best, Some(0));
        assert_eq!(chart.panels[1].best, Some(0));
        assert_eq!(
            (chart.panels[2].polarity, chart.panels[2].best),
            (Some(Polarity::Lower), Some(0))
        );

        let all_four = plan_lines(&[
            "| 지표 | 이전 | 이후 |",
            "| --- | ---: | ---: |",
            "| 처리량 | 100 tok/s | 250 tok/s |",
            "| 지연 시간 | 40 ms | 12 ms |",
            "| 적중률 | 50% | 88% |",
            "| 메모리 | 256 MiB | 96 MiB |",
        ]);
        assert!(matches!(
            all_four,
            Some(ref s) if s.title.as_deref() == Some("이후 is best on all 4 measures")
        ));

        let four_of_five = plan_lines(&[
            "| 지표 | 이전 | 이후 |",
            "| --- | ---: | ---: |",
            "| 처리량 | 100 tok/s | 250 tok/s |",
            "| 지연 시간 | 40 ms | 12 ms |",
            "| 적중률 | 50% | 88% |",
            "| 메모리 | 256 MiB | 96 MiB |",
            "| 맞은 횟수 | 10 | 12 |",
        ]);
        assert!(matches!(
            four_of_five,
            Some(ref s) if s.title.as_deref() == Some("이후 is best on 4 of 5 measures")
        ));
    }

    #[test]
    fn selects_progress_diverging_share_line_paired_grouped_and_bar_archetypes() {
        let progress = plan_lines(&[
            "| Suite | Gates |",
            "| --- | ---: |",
            "| Core | 12/12 |",
            "| Adapter | 9/12 |",
        ]);
        assert!(matches!(progress, Some(ref s) if s.kind == ChartKind::Progress && s.series[0].best == Some(0)));

        let diverging = plan_lines(&[
            "| Stage | Δ Latency |",
            "| --- | ---: |",
            "| Parse | -18% |",
            "| Layout | +6% |",
            "| Flush | -4% |",
        ]);
        assert!(matches!(diverging, Some(ref s) if s.kind == ChartKind::Diverging));

        let share = plan_lines(&[
            "| Bucket | Budget |",
            "| --- | ---: |",
            "| Model | 62% |",
            "| Tools | 25% |",
            "| Overhead | 13% |",
        ]);
        assert!(matches!(share, Some(ref s) if s.kind == ChartKind::Share && s.series[0].best.is_none()));

        let line = plan_lines(&[
            "| Run | Latency |",
            "| --- | ---: |",
            "| Run 1 | 48 ms |",
            "| Run 2 | 39 ms |",
            "| Run 3 | 31 ms |",
            "| Run 4 | 24 ms |",
        ]);
        assert!(matches!(line, Some(ref s) if s.kind == ChartKind::Line && s.series[0].best == Some(3)));

        let paired = plan_lines(&[
            "| Case | Before | After |",
            "| --- | ---: | ---: |",
            "| Cold start | 120 ms | **45 ms** |",
            "| Warm start | 30 ms | **12 ms** |",
        ]);
        assert!(matches!(
            paired,
            Some(ref s) if s.kind == ChartKind::Paired
                && s.title.as_deref() == Some("After is best on Cold start and Warm start")
        ));

        let grouped = plan_lines(&[
            "| Workload | Linux | macOS | Windows |",
            "| --- | ---: | ---: | ---: |",
            "| Startup | 14 ms | 18 ms | 29 ms |",
            "| Turn | 42 ms | 45 ms | 63 ms |",
        ]);
        assert!(matches!(grouped, Some(ref s) if s.kind == ChartKind::Grouped && s.series.len() == 3));

        let bar = plan_lines(&[
            "| Crate | Throughput |",
            "| --- | ---: |",
            "| parser | 410 tok/s |",
            "| codec | 290 tok/s |",
        ]);
        assert!(matches!(bar, Some(ref s) if s.kind == ChartKind::Bar && s.series[0].best == Some(0)));
    }
}

#[cfg(test)]
mod reject {
    use super::*;
    use crate::chart::table::parse_table;

    fn plan_lines(lines: &[&str]) -> Option<ChartSpec> {
        let table = parse_table(lines)?;
        plan_table_chart(&table)
    }

    #[test]
    fn rejects_non_numeric_single_row_and_constant_column_tables() {
        assert_eq!(
            plan_lines(&[
                "| Command | Role |",
                "| --- | --- |",
                "| serve | daemon |",
                "| acp | editor bridge |",
            ]),
            None
        );
        assert_eq!(
            plan_lines(&[
                "| Service | Latency |",
                "| --- | ---: |",
                "| api | 12 ms |",
                "| Total | 12 ms |",
            ]),
            None
        );
        assert_eq!(
            plan_lines(&[
                "| Worker | Retries | Timeout |",
                "| --- | ---: | ---: |",
                "| alpha | 3 | 30 s |",
                "| beta | 3 | 30 s |",
                "| gamma | 3 | 30 s |",
            ]),
            None
        );
        let tied = plan_lines(&[
            "| Engine | Throughput |",
            "| --- | ---: |",
            "| a | 200 tok/s |",
            "| b | 200 tok/s |",
            "| c | 140 tok/s |",
        ]);
        assert!(matches!(tied, Some(ref s) if s.series[0].best.is_none()));
    }
}

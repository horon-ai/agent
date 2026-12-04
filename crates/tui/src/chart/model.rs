//! Domain types for terminal charts planned from Markdown tables or `chart` fences.
//!
//! Every chart shape in `horon-tui` resolves to a [`ChartSpec`] before any
//! terminal cell is measured. Keeping one plain value model between the table
//! analyzer, the fence parser, and the renderer lets each stage stay pure and
//! testable without reaching into terminal state.

/// Maximum number of small-multiples panels a single chart may show.
pub const MAX_PANELS: usize = 6;

/// Maximum number of series drawn together in a grouped bar chart.
pub const MAX_GROUPED_SERIES: usize = 4;

/// Standard note attached when panels normalize their bars independently.
pub const SCALED_PER_PANEL_NOTE: &str = "scaled per panel";

/// Semantic unit family of a numeric series or cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dimension {
    /// Unitless counts or discrete item totals.
    Count,
    /// Percentages and percentage-point deltas (`0..=100` or signed `%`).
    Percent,
    /// Elapsed durations normalized to seconds (`s`).
    Duration,
    /// Data sizes normalized to bytes (`B`).
    Bytes,
    /// Monetary amounts tagged with their currency symbol or code.
    Currency,
    /// Throughput, frequency, or speedup multipliers (`tok/s`, `fps`, `2.4x`).
    Rate,
    /// Bounded `numerator/denominator` ratios normalized to `0..=100`.
    Score,
}

impl Dimension {
    /// Short lowercase identifier used in declarative specs and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::Percent => "percent",
            Self::Duration => "duration",
            Self::Bytes => "bytes",
            Self::Currency => "currency",
            Self::Rate => "rate",
            Self::Score => "score",
        }
    }
}

/// Direction in which a metric improves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Polarity {
    /// Larger values are better (throughput, accuracy, cache hit rate, score).
    Higher,
    /// Smaller values are better (latency, memory footprint, error rate, cost).
    Lower,
}

impl Polarity {
    /// Parse an explicit polarity keyword (`higher`/`up` vs `lower`/`down`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "higher" | "high" | "up" | "more" | "max" => Some(Self::Higher),
            "lower" | "low" | "down" | "less" | "min" => Some(Self::Lower),
            _ => None,
        }
    }

    /// Whether `candidate` strictly beats `incumbent` under this polarity.
    pub fn is_better(self, candidate: f64, incumbent: f64) -> bool {
        match self {
            Self::Higher => candidate > incumbent,
            Self::Lower => candidate < incumbent,
        }
    }
}

/// How bar lengths are scaled across series or panels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ScaleMode {
    /// One common scale shared across the chart.
    #[default]
    Shared,
    /// Independent normalization per panel (`scaled per panel`).
    PerPanel,
}

/// Visual layout family selected for a [`ChartSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChartKind {
    /// Single-series horizontal bars across categories.
    Bar,
    /// Two-series side-by-side comparison bars per category.
    Paired,
    /// Three-to-four series comparison bars per category.
    Grouped,
    /// Small-multiples panels, each normalized independently.
    Multiples,
    /// Signed positive/negative bars anchored around zero.
    Diverging,
    /// Parts-of-a-whole composition bar (`~100%` share).
    Share,
    /// Bounded `0..=100%` or `a/b` completion tracks.
    Progress,
    /// Ordered sequence trend rendered with vertical step blocks.
    Line,
}

impl ChartKind {
    /// Parse an explicit chart kind keyword from a `chart` fence.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bar" | "bars" => Some(Self::Bar),
            "paired" | "pair" => Some(Self::Paired),
            "grouped" | "group" => Some(Self::Grouped),
            "multiples" | "small-multiples" | "small_multiples" | "panels" => Some(Self::Multiples),
            "diverging" | "delta" | "diff" => Some(Self::Diverging),
            "share" | "stacked" | "composition" => Some(Self::Share),
            "progress" | "gauge" | "score" => Some(Self::Progress),
            "line" | "trend" | "sparkline" => Some(Self::Line),
            _ => None,
        }
    }
}

/// One datum inside a [`ChartSeries`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChartPoint {
    /// Normalized numeric magnitude used for scaling and comparisons.
    pub value: f64,
    /// Human-readable value label preserved from the source (`12.5 ms`, `355,108`).
    pub text: String,
    /// Whether the author emphasized this value (`**...**` or `__...__`).
    pub emphasis: bool,
}

impl ChartPoint {
    /// Build a chart point from its normalized value, display label, and emphasis flag.
    pub fn new(value: f64, text: impl Into<String>, emphasis: bool) -> Self {
        Self {
            value,
            text: text.into(),
            emphasis,
        }
    }
}

/// A named metric or alternative series aligned with [`ChartSpec::categories`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChartSeries {
    /// Display name of the series (column header or alternative name).
    pub name: String,
    /// Semantic dimension of the values in `points`.
    pub dim: Dimension,
    /// Canonical or display unit shared by `points` (empty when unitless).
    pub unit: String,
    /// Inferred or explicit optimization direction, when known.
    pub polarity: Option<Polarity>,
    /// Data points aligned with `ChartSpec::categories` (`None` for missing cells).
    pub points: Vec<Option<ChartPoint>>,
    /// Category index of the unique winning point when `polarity` picks a strict winner.
    pub best: Option<usize>,
}

impl ChartSeries {
    /// Create an empty series with its name, dimension, and unit.
    pub fn new(name: impl Into<String>, dim: Dimension, unit: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            dim,
            unit: unit.into(),
            polarity: None,
            points: Vec::new(),
            best: None,
        }
    }
}

/// One bar inside a [`ChartPanel`] of a [`ChartKind::Multiples`] chart.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelBar {
    /// Palette / legend index of the alternative this bar belongs to.
    pub series_index: usize,
    /// Display name of the alternative (matches `ChartSpec::legend[series_index]`).
    pub series_name: String,
    /// Normalized numeric value within this panel's metric dimension.
    pub value: f64,
    /// Formatted value text shown at the right of the bar.
    pub text: String,
    /// Whether the source cell carried bold emphasis.
    pub emphasis: bool,
}

impl PanelBar {
    /// Build one bar for a small-multiples panel.
    pub fn new(
        series_index: usize,
        series_name: impl Into<String>,
        value: f64,
        text: impl Into<String>,
        emphasis: bool,
    ) -> Self {
        Self {
            series_index,
            series_name: series_name.into(),
            value,
            text: text.into(),
            emphasis,
        }
    }
}

/// One self-scaled metric card inside a [`ChartKind::Multiples`] chart.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartPanel {
    /// Metric title shown at the top of the panel.
    pub title: String,
    /// Direction in which this panel's metric improves, if known.
    pub polarity: Option<Polarity>,
    /// Bars comparing each alternative on this panel's metric.
    pub bars: Vec<PanelBar>,
    /// Index into `bars` of the unique winning bar when `polarity` resolves one.
    pub best: Option<usize>,
}

impl ChartPanel {
    /// Create an empty small-multiples panel with `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            polarity: None,
            bars: Vec::new(),
            best: None,
        }
    }
}

/// Complete, layout-ready specification of a terminal chart.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartSpec {
    /// Selected visual chart archetype.
    pub kind: ChartKind,
    /// Optional headline or sweep summary (`After is best on ...`).
    pub title: Option<String>,
    /// Shared scale vs independent per-panel scaling.
    pub scale: ScaleMode,
    /// Short subtitle notes such as `scaled per panel`.
    pub notes: Vec<String>,
    /// Category labels along the primary axis for `series`-based charts.
    pub categories: Vec<String>,
    /// Ordered series names shown in the colour legend.
    pub legend: Vec<String>,
    /// Metric series for `Bar`, `Paired`, `Grouped`, `Diverging`, `Share`, `Progress`, and `Line`.
    pub series: Vec<ChartSeries>,
    /// Metric panels for `ChartKind::Multiples`.
    pub panels: Vec<ChartPanel>,
}

impl ChartSpec {
    /// Create an empty chart specification of `kind` with [`ScaleMode::Shared`].
    pub fn new(kind: ChartKind) -> Self {
        Self {
            kind,
            title: None,
            scale: ScaleMode::Shared,
            notes: Vec::new(),
            categories: Vec::new(),
            legend: Vec::new(),
            series: Vec::new(),
            panels: Vec::new(),
        }
    }
}

/// Horizontal alignment declared by a GFM delimiter cell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ColumnAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// One cell of a [`ParsedTable`], preserving both raw Markdown and cleaned text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawCell {
    pub raw: String,
    pub text: String,
    pub emphasis: bool,
}

/// A validated GFM Markdown table with uniform column width across all rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTable {
    pub headers: Vec<RawCell>,
    pub alignments: Vec<ColumnAlign>,
    pub rows: Vec<Vec<RawCell>>,
}

impl ParsedTable {
    /// Number of columns in the table.
    pub fn column_count(&self) -> usize {
        self.headers.len()
    }
}

/// Normalized numeric value extracted from a table cell.
#[derive(Debug, Clone, PartialEq)]
pub struct NumberCell {
    pub value: f64,
    pub dim: Dimension,
    pub unit: String,
    pub signed: bool,
    pub approx: bool,
    pub emphasis: bool,
    pub figure: String,
    pub text: String,
    pub score_ratio: Option<f64>,
}

/// Semantic classification of a single cell.
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedCell {
    Number(NumberCell),
    Text { text: String, emphasis: bool },
    Missing { text: String },
}

/// Role a column plays in chart planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnRole {
    Label,
    Sequence,
    Index,
    Measure,
}

/// Aggregated type and unit profile for one table column over non-summary rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnAnalysis {
    pub index: usize,
    pub name: String,
    pub align: ColumnAlign,
    pub role: ColumnRole,
    pub dim: Option<Dimension>,
    pub unit: String,
    pub mixed: bool,
    pub has_signed: bool,
    pub has_negative: bool,
    pub numeric_count: usize,
    pub missing_count: usize,
}

/// Full structural and semantic analysis of a [`ParsedTable`].
#[derive(Debug, Clone, PartialEq)]
pub struct TableAnalysis {
    pub cells: Vec<Vec<ParsedCell>>,
    pub columns: Vec<ColumnAnalysis>,
    pub rows: Vec<usize>,
    pub totals: Vec<usize>,
    pub label_column: Option<usize>,
    pub measure_columns: Vec<usize>,
    pub any_mixed_column: bool,
}

//! Terminal chart data model, Markdown table analyzer, planner, and `chart` fence parser.
//!
//! Assistant replies frequently compare measurements in GFM Markdown tables or
//! explicit `chart` code fences. This module owns the typed intermediate model
//! shared by the table analyzer, the chart planner, the fence parser, and the
//! cell renderer, keeping all parsing deterministic and local to `horon-tui`.

pub mod fence;
pub mod model;
pub mod plan;
pub mod table;

pub use fence::{MAX_FENCE_BYTES, parse_chart_fence};
pub use model::{ChartKind, ChartPanel, ChartPoint, ChartSeries, ChartSpec, Dimension, PanelBar, Polarity, ScaleMode};
pub use plan::{infer_polarity, plan_chart, plan_table_chart};
pub use table::{
    ColumnAlign, ColumnAnalysis, ColumnRole, NumberCell, ParsedCell, ParsedTable, RawCell, TableAnalysis,
    analyze_table, parse_cell, parse_table, strip_inline_marks,
};

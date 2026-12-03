//! End-to-end rendering and layout boundary tests for terminal charts.

use crate::chart::{
    ChartKind, ChartPanel, ChartPoint, ChartSeries, ChartSpec, Dimension, PanelBar, parse_table, plan_table_chart,
    render_chart, render_fence_chart, render_markdown_table_chart, render_table_rows,
};
use crate::theme::symbols::SymbolPreset;
use crate::theme::{Symbols, Theme};
use crate::wrap::{self, Indented};

fn plain_rows(rows: &[Indented]) -> Vec<String> {
    rows.iter()
        .map(|indented| {
            indented
                .line()
                .spans
                .iter()
                .map(|sp| sp.content.as_ref())
                .collect::<String>()
        })
        .collect()
}

fn assert_fits_width(rows: &[Indented], width: u16) {
    let limit = usize::from(width);
    for (idx, row) in rows.iter().enumerate() {
        let drawn: usize = row.line().spans.iter().map(|sp| wrap::drawn_width(&sp.content)).sum();
        assert!(
            drawn <= limit,
            "row {idx} exceeded width {limit} (drawn={drawn}): {:?}",
            row.line()
        );
    }
}

mod happy {
    use super::*;

    #[test]
    fn renders_two_column_small_multiples_at_96_cols_and_stacks_at_48_cols() {
        let md = [
            "| 지표 | 스폰 반영 전 | 반영 후 |",
            "| --- | ---: | ---: |",
            "| 분당 경험치 | 103,369 | **355,108** |",
            "| 맵 아래쪽 장식 발판에 있던 시간 | 54% | **0%** |",
            "| 사다리·줄 위에 있던 시간 | 12% | 22% |",
            "| 맞은 횟수 | 20 | 24 |",
        ];
        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();

        let parsed = parse_table(&md);
        assert!(parsed.is_some());
        let Some(table) = parsed else { return };
        let table_rows = render_table_rows(&table, &theme, symbols, 96);
        assert_eq!(table_rows.len(), 6);
        assert_fits_width(&table_rows, 96);

        let planned = plan_table_chart(&table);
        assert!(planned.is_some());
        let Some(spec) = planned else { return };
        let wide_opt = render_chart(&spec, &theme, symbols, 96);
        assert!(wide_opt.is_some());
        let Some(wide_rows) = wide_opt else { return };
        assert_fits_width(&wide_rows, 96);

        let wide_text = plain_rows(&wide_rows);
        println!("=== Multiples @ 96 cols ===");
        for line in &wide_text {
            println!("{line}");
        }
        let joined = wide_text.join("\n");
        assert!(joined.contains("반영 후 is best on 분당 경험치 and 맵 아래쪽 장식 발판에 있던 시간"));
        assert!(joined.contains("scaled per panel"));
        assert!(joined.contains("● 스폰 반영 전"));
        assert!(joined.contains("● 반영 후"));
        assert!(joined.contains("355,108 best"));
        assert!(joined.contains("▏ 0% best"));

        let top_pair_row = wide_text.iter().find(|line| {
            !line.contains(" is best on ")
                && line.contains("분당 경험치")
                && line.contains("맵 아래쪽 장식 발판에 있던 시간")
        });
        assert!(top_pair_row.is_some(), "expected 2-column top panel row: {joined}");
        let bottom_pair_row = wide_text
            .iter()
            .find(|line| line.contains("사다리·줄 위에 있던 시간") && line.contains("맞은 횟수"));
        assert!(
            bottom_pair_row.is_some(),
            "expected 2-column bottom panel row: {joined}"
        );

        if let (Some(top), Some(bot)) = (top_pair_row, bottom_pair_row) {
            let top_right_col = top
                .split_once("맵 아래쪽")
                .map_or(0, |(prefix, _)| wrap::drawn_width(prefix));
            let bot_right_col = bot
                .split_once("맞은 횟수")
                .map_or(0, |(prefix, _)| wrap::drawn_width(prefix));
            assert_eq!(top_right_col, 51);
            assert_eq!(
                top_right_col, bot_right_col,
                "right-column panels must align vertically"
            );
        }

        let narrow_opt = render_chart(&spec, &theme, symbols, 48);
        assert!(narrow_opt.is_some());
        let Some(narrow_rows) = narrow_opt else { return };
        assert_fits_width(&narrow_rows, 48);
        let narrow_text = plain_rows(&narrow_rows);
        assert!(
            !narrow_text.iter().any(|line| !line.contains(" is best on ")
                && line.contains("분당 경험치")
                && line.contains("맵 아래쪽")),
            "48-column view must stack panels into 1 column"
        );
    }

    #[test]
    fn renders_paired_grouped_bar_diverging_share_progress_and_line_within_bounds() {
        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();

        let cases: &[(&str, &[&str])] = &[
            (
                "paired",
                &[
                    "| 구간 | 변경 전 | 변경 후 |",
                    "| --- | ---: | ---: |",
                    "| 콜드 스타트 🚀 | 120 ms | **45 ms** |",
                    "| 웜 스타트 | 30 ms | **12 ms** |",
                ],
            ),
            (
                "grouped",
                &[
                    "| Workload | Linux | macOS | Windows |",
                    "| --- | ---: | ---: | ---: |",
                    "| Startup | 14 ms | 18 ms | 29 ms |",
                    "| Turn | 42 ms | 45 ms | 63 ms |",
                ],
            ),
            (
                "bar_extreme_ratio",
                &[
                    "| 항목 | 처리량 |",
                    "| --- | ---: |",
                    "| 아주 긴 한글 카테고리 이름이 폭 제한 안에서 잘리는지 점검 | 1,000,000 tok/s |",
                    "| 최소 비교군 | 1 tok/s |",
                ],
            ),
            (
                "diverging",
                &[
                    "| Stage | Δ Latency |",
                    "| --- | ---: |",
                    "| Parse | -18% |",
                    "| Layout | +6% |",
                    "| Flush | 0% |",
                ],
            ),
            (
                "share",
                &[
                    "| Bucket | Share |",
                    "| --- | ---: |",
                    "| Model | 62% |",
                    "| Tools | 25% |",
                    "| Idle | 13% |",
                ],
            ),
            (
                "progress",
                &[
                    "| Suite | Gates |",
                    "| --- | ---: |",
                    "| Core | 12/12 |",
                    "| Adapter | 9/12 |",
                ],
            ),
            (
                "line",
                &[
                    "| Run | Latency |",
                    "| --- | ---: |",
                    "| Run 1 | 48 ms |",
                    "| Run 2 | 39 ms |",
                    "| Run 3 | 31 ms |",
                    "| Run 4 | 24 ms |",
                ],
            ),
        ];

        for &(name, lines) in cases {
            for width in [20u16, 48, 84] {
                let rendered = render_markdown_table_chart(lines, &theme, symbols, width);
                assert!(rendered.is_some(), "{name} should render at width={width}");
                let Some(rows) = rendered else { continue };
                assert_fits_width(&rows, width);
            }
        }
    }

    #[test]
    fn renders_pure_ascii_glyphs_under_ascii_symbol_preset() {
        let theme = Theme::default();
        let ascii_symbols: Symbols = SymbolPreset::Ascii.symbols();

        let mult_rows = render_fence_chart(
            &[
                "series: Before, After",
                "Throughput: 100 tok/s, **320 tok/s**",
                "Errors: 14%, **0%**",
            ],
            &theme,
            ascii_symbols,
            80,
        );
        assert!(mult_rows.is_some());
        let Some(rows) = mult_rows else { return };
        assert_fits_width(&rows, 80);
        let text = plain_rows(&rows).join("\n");
        println!("=== Multiples @ ASCII ===");
        println!("{text}");
        assert!(text.contains("* Before"));
        assert!(text.contains("* After"));
        assert!(text.contains("#"));
        assert!(text.contains("| 0% best"));
        assert!(
            text.chars().all(|ch| ch == '\n' || ch.is_ascii()),
            "ASCII preset emitted non-ASCII characters: {text}"
        );

        let prog_rows = render_fence_chart(
            &["kind: progress", "Core: 12/12", "Adapter: 6/12"],
            &theme,
            ascii_symbols,
            60,
        );
        assert!(prog_rows.is_some());
        let Some(prog) = prog_rows else { return };
        assert_fits_width(&prog, 60);
        let prog_text = plain_rows(&prog).join("\n");
        assert!(prog_text.contains("#") && prog_text.contains("-"));
        assert!(prog_text.chars().all(|ch| ch == '\n' || ch.is_ascii()));
    }
}

mod reject {
    use super::*;

    #[test]
    fn returns_none_on_ultra_narrow_widths_and_empty_specs_without_panicking() {
        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();

        let mut valid_bar = ChartSpec::new(ChartKind::Bar);
        valid_bar.categories = vec!["A".to_string(), "B".to_string()];
        let mut s = ChartSeries::new("Latency", Dimension::Duration, "s");
        s.points = vec![
            Some(ChartPoint::new(0.01, "10 ms", true)),
            Some(ChartPoint::new(0.03, "30 ms", false)),
        ];
        valid_bar.series.push(s);

        assert_eq!(render_chart(&valid_bar, &theme, symbols, 0), None);
        assert_eq!(render_chart(&valid_bar, &theme, symbols, 1), None);
        assert_eq!(render_chart(&valid_bar, &theme, symbols, 17), None);

        let empty_multiples = ChartSpec::new(ChartKind::Multiples);
        assert_eq!(render_chart(&empty_multiples, &theme, symbols, 80), None);

        let mut barless_panel_spec = ChartSpec::new(ChartKind::Multiples);
        barless_panel_spec.panels.push(ChartPanel::new("Empty"));
        assert_eq!(render_chart(&barless_panel_spec, &theme, symbols, 80), None);

        let empty_bar = ChartSpec::new(ChartKind::Bar);
        assert_eq!(render_chart(&empty_bar, &theme, symbols, 80), None);

        let mut nan_spec = ChartSpec::new(ChartKind::Multiples);
        let mut p = ChartPanel::new("Metric");
        p.bars.push(PanelBar::new(0, "A", f64::NAN, "NaN", false));
        nan_spec.panels.push(p);
        assert_eq!(render_chart(&nan_spec, &theme, symbols, 80), None);

        let empty_share = ChartSpec::new(ChartKind::Share);
        assert_eq!(render_chart(&empty_share, &theme, symbols, 80), None);

        let mut single_pt_line = ChartSpec::new(ChartKind::Line);
        single_pt_line.categories = vec!["Run 1".to_string()];
        let mut ls = ChartSeries::new("V", Dimension::Count, "");
        ls.points = vec![Some(ChartPoint::new(10.0, "10", false))];
        single_pt_line.series.push(ls);
        assert_eq!(render_chart(&single_pt_line, &theme, symbols, 80), None);
    }
}

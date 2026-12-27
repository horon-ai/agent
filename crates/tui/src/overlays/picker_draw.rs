//! Drawing for the filterable list, its preview pane included.
//!
//! The state and the keys live in `picker`, which re-exports `draw` and the two
//! panel functions, so the call sites read the same as before the split. What
//! is here is geometry: how tall the panel is, where the list stops and the
//! preview starts, and how one row and one preview body read at a width.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::frame;
use super::picker::{Kind, Picker, Row};
use crate::fuzzy::{self, Match};
use crate::i18n::{self, ScreenKey, UiKey};
use crate::look;
use crate::theme::{Symbols, Theme};
use crate::wrap::{self, wrap_line};

/// Cells between a row's name and its second column.
const COLUMN_GAP: usize = 2;

/// Cells a name keeps before the second column gives way to it.
///
/// A row whose name would be cut shorter than this says nothing about itself,
/// so the time is dropped and the name takes the whole row instead.
const MIN_LABEL: usize = 10;

/// Preview rows the pane shows before it says there is more.
const PREVIEW_MAX: usize = 8;

/// Cells the preview body keeps clear on its left.
///
/// The list rows above it carry a one-cell margin before their marker, and a
/// body that started against the border would read as a second panel rather than
/// as the selected row's text.
const PREVIEW_INDENT: u16 = 1;

/// List rows the panel keeps when the preview wants the same space.
///
/// The panel rule clamps the row count to `1..=MIN_LIST_ROWS`, so this must
/// stay above 1: `clamp` panics when its maximum is below its minimum.
const MIN_LIST_ROWS: usize = 3;

/// Where the list is drawn inside `area`, for `rows` visible rows.
///
/// The panel is sized to its rows rather than to the screen, so a short list
/// leaves the conversation readable around it, and the frame that clears the
/// cells behind the list is this exact rectangle.
pub fn panel(area: Rect, rows: usize) -> Rect {
    panel_sized(area, rows.saturating_add(3))
}

/// The same panel, grown by the preview the visible rows carry.
///
/// `preview_lines` is the longest preview among the visible rows, already
/// capped by the caller; the rule line above the preview is added here. The
/// panel never spends the list's last three rows on a preview: a body is only
/// worth showing beside a list that can still be moved through, so a pane that
/// short keeps the list and drops the preview.
pub fn panel_with_preview(area: Rect, rows: usize, preview_lines: usize) -> Rect {
    panel_shape(area, rows, preview_lines).0
}

/// The panel rectangle and the rows the preview gets inside it.
fn panel_shape(area: Rect, rows: usize, preview_lines: usize) -> (Rect, usize) {
    let block = preview_block(preview_lines);
    let plain = panel_sized(area, rows.saturating_add(3));
    if block == 0 || area.width < 12 || area.height < 5 {
        return (plain, 0);
    }
    let rect = panel_sized(area, rows.saturating_add(3).saturating_add(block));
    // Inside the border the filter line takes one row, so the list and the
    // preview share what is left. The list keeps up to three
    // rows — all of them, when it has fewer — before the preview gets space.
    let shared = usize::from(rect.height).saturating_sub(3);
    if shared < rows.clamp(1, MIN_LIST_ROWS) + block {
        return (plain, 0);
    }
    (rect, block)
}

/// Rows the preview needs: its rule line plus its lines, or nothing at all.
fn preview_block(lines: usize) -> usize {
    if lines == 0 {
        return 0;
    }
    lines.min(PREVIEW_MAX) + 1
}

/// A panel `wanted` rows tall, kept inside `area` and centred in it.
fn panel_sized(area: Rect, wanted: usize) -> Rect {
    if area.width < 12 || area.height < 5 {
        return area;
    }
    let width = area.width.saturating_sub(4).min(78);
    let height = rows_cells(wanted)
        .min(area.height.saturating_sub(2))
        .max(5)
        .min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// A row count as a layout length, saturating at the largest one a layout takes.
fn rows_cells(rows: usize) -> u16 {
    u16::try_from(rows).unwrap_or(u16::MAX)
}

/// Draw the list over `area`.
pub fn draw(frame: &mut Frame<'_>, area: Rect, picker: &mut Picker, theme: &Theme, symbols: Symbols) {
    let lang = picker.language();
    if area.width < 12 || area.height < 5 {
        // No room for a border and one row. The list still owns every key, so
        // it says it is there instead of disappearing and swallowing them.
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                i18n::ui(lang, UiKey::PickerHiddenTooSmall),
                Style::default().fg(theme.core.muted),
            ))),
            area,
        );
        return;
    }
    // The list is modal, so the conversation behind it is not being read: a
    // character of it beside the panel (the panel is narrower than the pane)
    // reads as part of the list. The whole pane is cleared, then the panel is
    // drawn on the blank area.
    frame.render_widget(Clear, area);
    let rows = picker.visible_indices().len();
    let (rect, preview) = panel_shape(area, rows, wanted_preview(picker));
    frame.render_widget(Clear, rect);
    let hints = footer_hints(picker, lang);
    let inner = frame::draw(frame, rect, picker.title(), &hints, theme, &symbols);
    if inner.width == 0 || inner.height < 2 {
        return;
    }
    // A pane that came up shorter than the preview was sized for gives the
    // preview up before it gives up a list row.
    let preview = preview.min(usize::from(inner.height).saturating_sub(1 + rows.clamp(1, MIN_LIST_ROWS)));
    let list_rows = usize::from(inner.height).saturating_sub(1 + preview);
    let [filter_area, list_area, preview_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(rows_cells(list_rows)),
        Constraint::Length(rows_cells(preview)),
    ])
    .areas(inner);

    let (filter, style) = if picker.filter().is_empty() {
        (
            i18n::ui(lang, UiKey::PickerFilterPlaceholder).to_string(),
            Style::default().fg(theme.core.muted),
        )
    } else {
        (picker.filter().to_string(), Style::default().fg(theme.core.text))
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                i18n::ui(lang, UiKey::PickerFilterLabel),
                Style::default().fg(theme.core.muted),
            ),
            Span::styled(filter, style),
        ])),
        filter_area,
    );

    picker.set_page(list_area.height as usize);
    if picker.visible_indices().is_empty() {
        // An empty result says why it is empty; the preview is not drawn at
        // all, so no row that the filter removed can leave its words behind.
        frame.render_widget(Paragraph::new(empty_line(picker, theme, &symbols, lang)), list_area);
    } else {
        let height = list_area.height as usize;
        let start = picker.window_start(height);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for offset in 0..height {
            let Some(index) = picker.visible_indices().get(start + offset).copied() else {
                break;
            };
            let Some(row) = picker.row_at(index) else {
                break;
            };
            lines.push(row_line(
                row,
                start + offset == picker.selection(),
                picker.filter(),
                theme,
                symbols,
                list_area.width,
                lang,
            ));
        }
        frame.render_widget(Paragraph::new(lines), list_area);
    }

    if preview > 0 {
        render_preview(frame, preview_area, picker, theme, symbols);
    }
}

/// The keys written into the bottom border.
fn footer_hints(picker: &Picker, lang: horon_agent_tool_types::Language) -> String {
    if picker.visible_indices().is_empty() {
        return i18n::ui(lang, UiKey::PickerEscClose).to_string();
    }
    let key = match picker.kind() {
        Kind::Jobs => UiKey::PickerFooterJobs,
        Kind::Queue => UiKey::PickerFooterQueue,
        Kind::Todos => UiKey::PickerFooterTodos,
        Kind::Sessions => UiKey::PickerFooterSessions,
        Kind::ArchivedSessions => UiKey::PickerFooterRestore,
        _ => UiKey::PickerFooterSelect,
    };
    let index = (picker.selection() + 1).to_string();
    let total = picker.visible_indices().len().to_string();
    i18n::ui(lang, key).replace("{i}", &index).replace("{n}", &total)
}

/// The one row drawn where the rows would be when there are none: the turning
/// mark while they load, the failure in the error colour, or why it is empty.
fn empty_line(
    picker: &Picker,
    theme: &Theme,
    symbols: &Symbols,
    lang: horon_agent_tool_types::Language,
) -> Line<'static> {
    let muted = Style::default().fg(theme.core.muted);
    if let Some(message) = picker.error() {
        return Line::from(vec![
            Span::styled(
                format!(" {} ", symbols.tool_error),
                Style::default().fg(theme.core.error),
            ),
            Span::styled(message.to_string(), Style::default().fg(theme.core.error)),
        ]);
    }
    if picker.is_loading() {
        let spin = if picker.spin().is_empty() {
            symbols.spinner.first().copied().unwrap_or(symbols.tool_running)
        } else {
            picker.spin()
        };
        return Line::from(vec![
            Span::styled(format!(" {spin} "), Style::default().fg(theme.core.accent)),
            Span::styled(i18n::screen(lang, ScreenKey::PickerLoading), muted),
        ]);
    }
    let text = if picker.filtered_out() {
        i18n::screen(lang, ScreenKey::PickerNoMatch)
    } else if picker.empty_text().is_empty() {
        i18n::screen(lang, ScreenKey::PickerEmpty)
    } else {
        picker.empty_text()
    };
    Line::from(Span::styled(format!(" {text}"), muted))
}

/// The longest preview the visible rows carry, capped at what the pane shows.
///
/// The largest one, not the selected row's, sizes the panel: a pane that grew
/// and shrank as the selection moved would make the list jump under the arrow
/// keys.
fn wanted_preview(picker: &Picker) -> usize {
    picker
        .visible_indices()
        .iter()
        .filter_map(|index| picker.row_at(*index))
        .map(|row| row.preview.len())
        .max()
        .unwrap_or(0)
        .min(PREVIEW_MAX)
}

/// The rule line and the selected row's body, wrapped to the pane's width.
///
/// The body keeps the list rows' one-cell left margin, so its text lines up
/// under theirs instead of starting against the border.
fn render_preview(frame: &mut Frame<'_>, area: Rect, picker: &Picker, theme: &Theme, symbols: Symbols) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let rule = symbols
        .rule
        .repeat(usize::from(area.width) / UnicodeWidthStr::width(symbols.rule).max(1));
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(rule, Style::default().fg(theme.surface.dim)))),
        Rect::new(area.x, area.y, area.width, 1),
    );
    let Some(row) = picker.selected_row() else {
        return;
    };
    if row.preview.is_empty() || area.height < 2 {
        return;
    }
    // The body is inset by the same margin the list rows use, so its first
    // column lines up under theirs and the wrap width is what is left inside
    // the panel rather than the full border-to-border width.
    let inset = PREVIEW_INDENT.min(area.width);
    let body = Rect::new(
        area.x.saturating_add(inset),
        area.y + 1,
        area.width.saturating_sub(inset),
        area.height - 1,
    );
    let style = Style::default().fg(theme.core.muted);
    let width = usize::from(body.width);
    let mut rows: Vec<Line<'static>> = Vec::new();
    for line in &row.preview {
        rows.extend(wrap_line(&Line::from(Span::styled(line.clone(), style)), width));
    }
    // The body keeps more rows than the pane has only when the preview is
    // longer than the panel: the last kept row says so rather than stopping
    // mid-sentence as if that were the end.
    let cut = rows.len() > usize::from(body.height);
    rows.truncate(usize::from(body.height));
    if cut && let Some(last) = rows.pop() {
        rows.push(cut_row(last, width, symbols.ellipsis));
    }
    frame.render_widget(Paragraph::new(rows), body);
}

/// Cut one wrapped row to leave room for the mark that says it continues.
fn cut_row(row: Line<'static>, width: usize, ellipsis: &'static str) -> Line<'static> {
    let budget = width.saturating_sub(UnicodeWidthStr::width(ellipsis)).max(1);
    let mut used = 0;
    let mut full = false;
    let mut last = Style::default();
    let mut spans: Vec<Span<'static>> = Vec::new();
    for span in &row.spans {
        last = span.style;
        let mut text = String::new();
        for character in span.content.chars() {
            let cells = UnicodeWidthChar::width(character).unwrap_or(0);
            if used + cells > budget {
                full = true;
                break;
            }
            used += cells;
            text.push(character);
        }
        if !text.is_empty() {
            spans.push(Span::styled(text, span.style));
        }
        if full {
            break;
        }
    }
    spans.push(Span::styled(ellipsis, last));
    Line::from(spans)
}

/// One row as it is drawn: the label, the marker for the row in force, and the
/// second column.
///
/// The chosen row carries the accent rail in its first column and the selected
/// style across the whole row (reversed text where the terminal has no
/// backgrounds), so which row `enter` would take is never a matter of colour
/// alone. The second column is flush with the row's right edge, so the times
/// read down the list instead of starting wherever the name before them ended;
/// the label is cut to leave it that room. A pane too narrow for both keeps the
/// name and drops the second column, because the name is what a row is chosen
/// by, and a clipped time says less than a clipped name.
fn row_line(
    row: &Row,
    chosen: bool,
    filter: &str,
    theme: &Theme,
    symbols: Symbols,
    width: u16,
    lang: horon_agent_tool_types::Language,
) -> Line<'static> {
    let selected = theme.selected();
    let base = if chosen {
        selected.fg(theme.core.text).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.core.text)
    };
    let lead_width = UnicodeWidthStr::width(symbols.rail) + 1;
    let pinned = if row.pinned {
        i18n::notice(lang, i18n::NoticeKey::PickerTagPinned)
    } else {
        ""
    };
    let pinned_width = UnicodeWidthStr::width(pinned);
    let current = if row.current {
        i18n::notice(lang, i18n::NoticeKey::PickerTagCurrent)
    } else {
        ""
    };
    let current_width = UnicodeWidthStr::width(current);
    let available = usize::from(width).saturating_sub(lead_width);
    let name_room = available.saturating_sub(pinned_width + current_width);
    let detail_width = UnicodeWidthStr::width(row.detail.as_str());
    let column = if detail_width > 0 && name_room > detail_width + COLUMN_GAP + MIN_LABEL {
        Some(detail_width + COLUMN_GAP)
    } else {
        None
    };
    let label_room = column.map_or(name_room, |column| name_room - column);
    let label = look::truncate_text(&row.label, label_room, symbols.ellipsis);
    let label_width = UnicodeWidthStr::width(label.as_ref());
    // The emphasis is what makes a fuzzy hit legible: `mdl` and `model` both
    // land on `model`, and the underline says which characters the filter used.
    let matched = (!filter.is_empty()).then(|| fuzzy::find(filter, &row.label)).flatten();
    let mut spans = Vec::with_capacity(8);
    if chosen {
        spans.push(Span::styled(symbols.rail, selected.fg(theme.core.accent)));
        spans.push(Span::styled(" ", base));
    } else {
        spans.push(Span::raw(" ".repeat(lead_width)));
    }
    push_label_spans(&mut spans, label, matched.as_ref(), base);
    let accent = base.fg(theme.core.accent).remove_modifier(Modifier::BOLD);
    if row.pinned {
        spans.push(Span::styled(pinned, accent));
    }
    if row.current {
        spans.push(Span::styled(current, accent));
    }
    let used = lead_width + label_width + pinned_width + current_width;
    if column.is_some() {
        // The pad is what puts the second column on the right edge; it
        // carries the row's own style so a selected row stays one block.
        let pad = usize::from(width).saturating_sub(used + detail_width);
        spans.push(Span::styled(wrap::padding(pad).content, base));
        let detail = if chosen {
            base
        } else {
            Style::default().fg(theme.core.muted)
        };
        spans.push(Span::styled(row.detail.clone(), detail));
    } else if chosen {
        let pad = usize::from(width).saturating_sub(used);
        spans.push(Span::styled(wrap::padding(pad).content, base));
    }
    Line::from(spans)
}

/// Append the label split at the characters the filter matched.
///
/// The matched characters carry the row's style plus bold and underline, so
/// the mark survives a terminal that renders no colour. `label` is the label
/// already cut to the pane, and the positions are character indices into the
/// whole label; cutting keeps a prefix, so the indices still line up.
fn push_label_spans(
    spans: &mut Vec<Span<'static>>,
    label: std::borrow::Cow<'_, str>,
    matched: Option<&Match>,
    base: Style,
) {
    let positions: &[usize] = match matched {
        Some(found) => &found.positions,
        None => &[],
    };
    if positions.is_empty() {
        spans.push(Span::styled(label.into_owned(), base));
        return;
    }
    let emphasis = base.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    let mut run = String::new();
    let mut run_matched: Option<bool> = None;
    for (index, character) in label.chars().enumerate() {
        let hit = positions.binary_search(&index).is_ok();
        if run_matched != Some(hit) {
            if let Some(previous) = run_matched {
                let style = if previous { emphasis } else { base };
                spans.push(Span::styled(std::mem::take(&mut run), style));
            }
            run_matched = Some(hit);
        }
        run.push(character);
    }
    if let Some(previous) = run_matched {
        let style = if previous { emphasis } else { base };
        spans.push(Span::styled(run, style));
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::i18n::Language;
    use crate::theme::SymbolPreset;

    fn models() -> Picker {
        Picker::new(
            Kind::Models,
            "Models",
            vec![
                Row::new("claude-sonnet", "a").with_detail("fast").marked(true),
                Row::new("claude-opus", "b").with_detail("deep"),
                Row::new("gpt", "c"),
            ],
            "no models reported",
        )
    }

    fn render(picker: &mut Picker, width: u16, height: u16, preset: SymbolPreset) -> Vec<String> {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, frame.area(), picker, &theme, preset.symbols()))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect()
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans.iter().map(|span| span.content.as_ref()).collect()
    }

    #[test]
    fn the_title_and_the_keys_are_written_into_the_border() {
        let mut picker = models();
        let rows = render(&mut picker, 60, 12, SymbolPreset::Unicode);
        let top = rows.iter().find(|row| row.contains('╭')).expect("top border");
        assert!(top.contains("╭─ Models "), "{top:?}");
        let bottom = rows.iter().find(|row| row.contains('╰')).expect("bottom border");
        assert!(bottom.contains("1/3 · enter select · esc close"), "{bottom:?}");
    }

    #[test]
    fn the_chosen_row_carries_the_rail_and_the_others_a_blank_in_its_place() {
        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();
        let row = Row::new("claude-sonnet", "a").with_detail("fast");
        let chosen = row_line(&row, true, "", &theme, symbols, 40, Language::En);
        let other = row_line(&row, false, "", &theme, symbols, 40, Language::En);
        assert_eq!(chosen.spans[0].content, "▌");
        assert_eq!(chosen.spans[0].style.fg, Some(theme.core.accent));
        assert!(chosen.spans[1].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(chosen.spans[1].style.bg, Some(theme.prompt.selected_bg));
        assert_eq!(line_text(&chosen), "▌ claude-sonnet                     fast");
        assert_eq!(line_text(&other), "  claude-sonnet                     fast");
        assert_eq!(other.spans[0].style.bg, None);
    }

    #[test]
    fn without_backgrounds_the_chosen_row_is_reversed_and_still_has_its_rail() {
        let theme = crate::theme::depth::adapt(&Theme::default(), crate::theme::ColorDepth::None);
        let row = Row::new("claude-sonnet", "a");
        let chosen = row_line(&row, true, "", &theme, SymbolPreset::Ascii.symbols(), 30, Language::En);
        assert_eq!(line_text(&chosen), format!("| claude-sonnet{}", " ".repeat(15)));
        assert!(chosen.spans[1].style.add_modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn a_list_with_no_rows_says_why_and_a_loading_one_turns() {
        let mut empty = Picker::new(Kind::Models, "Models", Vec::new(), "no models reported");
        let rows = render(&mut empty, 60, 10, SymbolPreset::Unicode);
        assert!(rows.iter().any(|row| row.contains(" no models reported ")), "{rows:?}");
        assert!(rows.iter().any(|row| row.contains("╰─ esc close ")), "{rows:?}");

        let mut bare = Picker::new(Kind::Models, "Models", Vec::new(), "");
        let rows = render(&mut bare, 60, 10, SymbolPreset::Unicode);
        assert!(rows.iter().any(|row| row.contains(" nothing to show ")), "{rows:?}");

        let mut loading = Picker::loading(Kind::Models, "Models", "no models reported");
        loading.set_spin("⠹");
        let rows = render(&mut loading, 60, 10, SymbolPreset::Unicode);
        assert!(rows.iter().any(|row| row.contains(" ⠹ loading ")), "{rows:?}");
    }

    #[test]
    fn a_failed_list_shows_the_failure_with_its_mark_in_the_error_colour() {
        let mut picker = Picker::loading(Kind::Models, "Models", "no models reported");
        picker.fail("the harness did not answer");
        let rows = render(&mut picker, 60, 10, SymbolPreset::Unicode);
        assert!(
            rows.iter().any(|row| row.contains(" ✕ the harness did not answer ")),
            "{rows:?}"
        );
        let ascii = render(&mut picker, 60, 10, SymbolPreset::Ascii);
        assert!(
            ascii.iter().any(|row| row.contains(" x the harness did not answer ")),
            "{ascii:?}"
        );
    }

    #[test]
    fn a_filter_that_matches_nothing_is_told_apart_from_an_empty_list() {
        let mut picker = models();
        for character in "zzz".chars() {
            picker.on_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char(character),
                crossterm::event::KeyModifiers::NONE,
            ));
        }
        let rows = render(&mut picker, 60, 10, SymbolPreset::Unicode);
        assert!(
            rows.iter().any(|row| row.contains(" nothing matches that filter ")),
            "{rows:?}"
        );
    }

    #[test]
    fn a_long_title_is_cut_before_the_detail_without_splitting_a_wide_character() {
        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();
        let row = Row::new("아주아주아주아주아주긴모델이름입니다", "a").with_detail("fast");
        let line = row_line(&row, false, "", &theme, symbols, 24, Language::En);
        assert_eq!(line_text(&line), "  아주아주아주아…   fast");
        assert_eq!(look::spans_width(&line.spans), 24);
        let narrow = row_line(&row, true, "", &theme, symbols, 12, Language::En);
        assert_eq!(line_text(&narrow), "▌ 아주아주… ");
        assert!(look::spans_width(&narrow.spans) <= 12);
        let ko_row = Row::new("작업 항목", "a").with_detail("진행").marked(true).pinned(true);
        let ko_line = row_line(&ko_row, true, "", &theme, symbols, 40, Language::Ko);
        let ko_text = line_text(&ko_line);
        assert!(
            ko_text.contains("(고정됨)") && ko_text.contains("(현재)"),
            "{ko_text:?}"
        );
        assert_eq!(look::spans_width(&ko_line.spans), 40, "{ko_text:?}");
    }

    #[test]
    fn the_ascii_preset_frames_the_list_with_plain_characters() {
        let mut picker = models();
        let rows = render(&mut picker, 60, 12, SymbolPreset::Ascii);
        let top = rows.iter().find(|row| row.contains("Models")).expect("title row");
        assert!(top.starts_with("  +- Models "), "{top:?}");
        assert!(rows.iter().any(|row| row.contains("|| claude-sonnet")), "{rows:?}");
    }
}

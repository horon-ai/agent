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
use unicode_segmentation::UnicodeSegmentation;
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
        let hidden = wrap_line(
            &Line::from(Span::styled(
                i18n::ui(lang, UiKey::PickerHiddenTooSmall),
                Style::default().fg(theme.core.muted),
            )),
            usize::from(area.width).max(1),
        );
        frame.render_widget(Paragraph::new(hidden), area);
        return;
    }
    // The list is modal, so the conversation behind it is not being read: a
    // character of it beside the panel (the panel is narrower than the pane)
    // reads as part of the list. The whole pane is cleared, then the panel is
    // drawn on the blank area.
    frame.render_widget(Clear, area);
    let rows = picker.visible_indices().len();
    let panel_width = area.width.saturating_sub(4).min(78);
    let body_width = usize::from(panel_width.saturating_sub(2 + PREVIEW_INDENT)).max(1);
    let empty_content = if rows == 0 {
        Some(wrap_empty_lines(empty_lines(picker, theme, &symbols, lang), body_width))
    } else {
        None
    };
    let layout_rows = empty_content.as_ref().map_or(rows, |lines| lines.len().max(1));
    let (rect, preview) = panel_shape(area, layout_rows, wanted_preview(picker, body_width, &symbols));
    frame.render_widget(Clear, rect);
    let hints = footer_hints(picker, lang, symbols.separator);
    let inner = frame::draw(frame, rect, picker.title(), &hints, theme, &symbols);
    if inner.width == 0 || inner.height < 2 {
        return;
    }
    // A pane that came up shorter than the preview was sized for gives the
    // preview up before it gives up a list row.
    let preview = preview.min(usize::from(inner.height).saturating_sub(1 + layout_rows.clamp(1, MIN_LIST_ROWS)));
    let list_rows = usize::from(inner.height).saturating_sub(1 + preview);
    let [filter_area, list_area, preview_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(rows_cells(list_rows)),
        Constraint::Length(rows_cells(preview)),
    ])
    .areas(inner);

    let filter_label = i18n::ui(lang, UiKey::PickerFilterLabel);
    let filter_room = usize::from(filter_area.width).saturating_sub(UnicodeWidthStr::width(filter_label));
    let (filter, style) = if picker.filter().is_empty() {
        (
            look::truncate_text(
                i18n::ui(lang, UiKey::PickerFilterPlaceholder),
                filter_room,
                symbols.ellipsis,
            )
            .into_owned(),
            Style::default().fg(theme.core.muted),
        )
    } else {
        (
            truncate_tail(picker.filter(), filter_room, symbols.ellipsis),
            Style::default().fg(theme.core.text),
        )
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(filter_label, Style::default().fg(theme.core.muted)),
            Span::styled(filter, style),
        ])),
        filter_area,
    );

    picker.set_page(list_area.height as usize);
    if let Some(mut empty_lines) = empty_content {
        // An empty result says why it is empty; the preview is not drawn at
        // all, so no row that the filter removed can leave its words behind.
        // Wrap across the available list rows with the same 1-cell left margin
        // the preview pane uses so narrow terminals never chop messages mid-word.
        let inset = PREVIEW_INDENT.min(list_area.width);
        let body = Rect::new(
            list_area.x.saturating_add(inset),
            list_area.y,
            list_area.width.saturating_sub(inset),
            list_area.height,
        );
        if body.width > 0 && body.height > 0 {
            let width = usize::from(body.width);
            let cut = empty_lines.len() > usize::from(body.height);
            empty_lines.truncate(usize::from(body.height));
            if cut && let Some(last) = empty_lines.pop() {
                empty_lines.push(cut_row(last, width, symbols.ellipsis));
            }
            frame.render_widget(Paragraph::new(empty_lines), body);
        }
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
fn footer_hints(picker: &Picker, lang: horon_agent_tool_types::Language, separator: &str) -> String {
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
    let hints = i18n::ui(lang, key).replace("{i}", &index).replace("{n}", &total);
    if separator.is_ascii() && hints.contains(" · ") {
        hints.replace(" · ", &format!(" {separator} "))
    } else {
        hints
    }
}

/// Keep the trailing grapheme clusters of a typed filter visible inside
/// `max_width` cells, prefixed with `ellipsis` when overflowed, so typing in a
/// narrow picker never disappears off the right edge or splits combining marks.
pub(super) fn truncate_tail(text: &str, max_width: usize, ellipsis: &str) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(text) <= max_width {
        return text.to_string();
    }
    let ellipsis_width = UnicodeWidthStr::width(ellipsis);
    if max_width <= ellipsis_width {
        return look::truncate_text(ellipsis, max_width, "").into_owned();
    }
    let budget = max_width - ellipsis_width;
    let mut used = 0usize;
    let mut kept: Vec<&str> = Vec::new();
    for grapheme in text.graphemes(true).rev() {
        let width = UnicodeWidthStr::width(grapheme);
        if used + width > budget {
            break;
        }
        used += width;
        kept.push(grapheme);
    }
    kept.reverse();
    let kept_bytes: usize = kept.iter().map(|grapheme| grapheme.len()).sum();
    let mut out = String::with_capacity(ellipsis.len() + kept_bytes);
    out.push_str(ellipsis);
    for grapheme in kept {
        out.push_str(grapheme);
    }
    out
}

/// Wrap each empty/loading/error line to `width` cells while keeping explicit
/// line breaks separate.
fn wrap_empty_lines(lines: Vec<Line<'static>>, width: usize) -> Vec<Line<'static>> {
    lines.into_iter().flat_map(|line| wrap_line(&line, width)).collect()
}

/// The content drawn where the rows would be when there are none: the turning
/// mark while they load, the failure in the error colour, or why it is empty.
///
/// Rendered inside a 1-cell inset body, so it carries no leading space of its
/// own and wrapped continuation rows align cleanly under the first column.
fn empty_lines(
    picker: &Picker,
    theme: &Theme,
    symbols: &Symbols,
    lang: horon_agent_tool_types::Language,
) -> Vec<Line<'static>> {
    let muted = Style::default().fg(theme.core.muted);
    if let Some(message) = picker.error() {
        let error_style = Style::default().fg(theme.core.error);
        let mut parts = message.lines();
        let first = sanitize_picker_line(parts.next().unwrap_or(""));
        let mut out = vec![Line::from(vec![
            Span::styled(format!("{} ", symbols.tool_error), error_style),
            Span::styled(first, error_style),
        ])];
        for extra in parts {
            out.push(Line::from(Span::styled(sanitize_picker_line(extra), error_style)));
        }
        return out;
    }
    if picker.is_loading() {
        let spin = if picker.spin().is_empty() {
            symbols.spinner.first().copied().unwrap_or(symbols.tool_running)
        } else {
            picker.spin()
        };
        return vec![Line::from(vec![
            Span::styled(format!("{spin} "), Style::default().fg(theme.core.accent)),
            Span::styled(i18n::screen(lang, ScreenKey::PickerLoading), muted),
        ])];
    }
    let text = if picker.filtered_out() {
        i18n::screen(lang, ScreenKey::PickerNoMatch)
    } else if picker.empty_text().is_empty() {
        i18n::screen(lang, ScreenKey::PickerEmpty)
    } else {
        picker.empty_text()
    };
    let mut out: Vec<Line<'static>> = text
        .lines()
        .map(|part| Line::from(Span::styled(part.to_string(), muted)))
        .collect();
    if out.is_empty() {
        out.push(Line::from(Span::styled(String::new(), muted)));
    }
    out
}

/// The longest wrapped preview the visible rows carry at `body_width`, capped
/// at what the pane shows.
///
/// The largest one, not the selected row's, sizes the panel: a pane that grew
/// and shrank as the selection moved would make the list jump under the arrow
/// keys. Counting wrapped rows (rather than raw `preview.len()`) ensures narrow
/// panes do not prematurely truncate wrapped URLs or hints when vertical room
/// is available.
fn wanted_preview(picker: &Picker, body_width: usize, symbols: &Symbols) -> usize {
    let style = Style::default();
    picker
        .visible_indices()
        .iter()
        .filter_map(|index| picker.row_at(*index))
        .map(|row| preview_wrapped_rows(row, body_width, style, symbols).len())
        .max()
        .unwrap_or(0)
        .min(PREVIEW_MAX)
}

fn preview_wrapped_rows(row: &Row, width: usize, style: Style, symbols: &Symbols) -> Vec<Line<'static>> {
    let mut rows: Vec<Line<'static>> = Vec::new();
    for line in &row.preview {
        if line.contains('\n') {
            for part in line.split('\n') {
                let clean = sanitize_picker_line(part);
                let adapted = look::adapt_chrome(&clean, symbols).into_owned();
                rows.extend(wrap_line(&Line::from(Span::styled(adapted, style)), width));
            }
        } else {
            let clean = sanitize_picker_line(line);
            let adapted = look::adapt_chrome(&clean, symbols).into_owned();
            rows.extend(wrap_line(&Line::from(Span::styled(adapted, style)), width));
        }
    }
    rows
}

/// Strip terminal escape sequences and replace control characters on one picker
/// line so daemon/MCP/skill/tool metadata never corrupts cell widths or leaks
/// raw escapes to the terminal.
pub(crate) fn sanitize_picker_line(text: &str) -> String {
    let stripped = look::strip_ansi_escapes(text);
    stripped
        .chars()
        .map(|character| if character.is_control() { ' ' } else { character })
        .collect::<String>()
        .trim_end()
        .to_string()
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
    let mut rows = preview_wrapped_rows(row, width, style, &symbols);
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
    if width == 0 {
        return Line::default();
    }
    let mark = UnicodeWidthStr::width(ellipsis);
    let last_style = row.spans.last().map_or_else(Style::default, |span| span.style);
    if width <= mark {
        return Line::from(Span::styled(
            look::truncate_text(ellipsis, width, "").into_owned(),
            last_style,
        ));
    }
    let budget = width - mark;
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
    let raw_label = sanitize_picker_line(&row.label);
    let raw_detail = look::adapt_chrome(&sanitize_picker_line(&row.detail), &symbols).into_owned();
    let available = usize::from(width).saturating_sub(lead_width);
    let name_room = available.saturating_sub(pinned_width + current_width);
    let detail_width = UnicodeWidthStr::width(raw_detail.as_str());
    let column = if detail_width > 0 && name_room > detail_width + COLUMN_GAP + MIN_LABEL {
        Some(detail_width + COLUMN_GAP)
    } else {
        None
    };
    let label_room = column.map_or(name_room, |column| name_room - column);
    let label = look::truncate_text(&raw_label, label_room, symbols.ellipsis);
    let label_width = UnicodeWidthStr::width(label.as_ref());
    // The emphasis is what makes a fuzzy hit legible: `mdl` and `model` both
    // land on `model`, and the underline says which characters the filter used.
    let matched = (!filter.is_empty()).then(|| fuzzy::find(filter, &raw_label)).flatten();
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
        spans.push(Span::styled(raw_detail, detail));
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

    #[test]
    fn narrow_picker_wraps_korean_empty_text_and_keeps_long_filter_tail_visible() {
        let render_visible = |picker: &mut Picker, width: u16, height: u16| -> Vec<String> {
            let theme = Theme::default();
            let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            terminal
                .draw(|frame| draw(frame, frame.area(), picker, &theme, SymbolPreset::Unicode.symbols()))
                .expect("draw");
            let buffer = terminal.backend().buffer().clone();
            (0..height)
                .map(|y| {
                    let mut line = String::new();
                    let mut x = 0;
                    while x < width {
                        let symbol = buffer[(x, y)].symbol();
                        let cell_w = UnicodeWidthStr::width(symbol).max(1);
                        line.push_str(symbol);
                        x = x.saturating_add(u16::try_from(cell_w).unwrap_or(1));
                    }
                    line
                })
                .collect()
        };

        let empty_msg = "스웜 하위 세션이 없습니다. `task` 하위 작업은 Subagents 패널을 확인하세요";
        let mut empty = Picker::new(Kind::Swarm, "Swarm", Vec::new(), empty_msg);
        empty.set_language(Language::Ko);
        let rows = render_visible(&mut empty, 42, 16);
        let joined = rows.join("\n");
        assert!(
            joined.contains("스웜 하위 세션이 없습니다") && joined.contains("확인하세요"),
            "narrow empty state must wrap without chopping the tail:\n{joined}"
        );

        let mut filtered = models();
        filtered.set_language(Language::Ko);
        for character in "아주긴한국어필터문자열테스트1234567890끝표시".chars() {
            filtered.on_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char(character),
                crossterm::event::KeyModifiers::NONE,
            ));
        }
        let frows = render_visible(&mut filtered, 42, 12);
        let filter_row = frows
            .iter()
            .find(|row| row.contains("필터:"))
            .expect("filter row present");
        assert!(
            filter_row.contains("…") && filter_row.contains("끝표시"),
            "narrow filter row must keep typed tail visible with leading ellipsis: {filter_row:?}"
        );

        // Combining marks and NFD Hangul Jamo stay attached to their base cluster.
        assert_eq!(truncate_tail("xxxxe\u{0301}yz", 3, "…"), "…yz");
        assert_eq!(truncate_tail("xxxxe\u{0301}yz", 4, "…"), "…e\u{0301}yz");
        assert_eq!(
            truncate_tail("\u{1100}\u{1161}\u{1102}\u{1161}\u{1103}\u{1161}", 3, "…"),
            "…\u{1103}\u{1161}"
        );

        // cut_row respects narrow ASCII ellipsis widths without overflowing.
        let clipped_ascii = cut_row(Line::from("abcdef"), 3, "...");
        assert_eq!(line_text(&clipped_ascii), "...");
        assert_eq!(look::spans_width(&clipped_ascii.spans), 3);
        let clipped_tight = cut_row(Line::from("abcdef"), 2, "...");
        assert_eq!(line_text(&clipped_tight), "..");
        assert_eq!(look::spans_width(&clipped_tight.spans), 2);

        // Multiline picker errors keep separate lines instead of gluing words together.
        let mut failed = Picker::loading(Kind::Models, "Models", "empty");
        failed.set_language(Language::Ko);
        failed.fail("연결 실패:\n권한 거부됨");
        let err_rows = render_visible(&mut failed, 40, 12);
        let err_joined = err_rows.join("\n");
        assert!(
            !err_joined.contains("연결 실패:권한 거부됨"),
            "multiline error glued lines together:\n{err_joined}"
        );
        assert!(
            err_rows.iter().any(|row| row.contains("연결 실패:"))
                && err_rows.iter().any(|row| row.contains("권한 거부됨")),
            "expected both error lines rendered separately:\n{err_joined}"
        );

        // Tiny areas wrap PickerHiddenTooSmall so the esc-to-close hint remains visible.
        let mut tiny = models();
        tiny.set_language(Language::Ko);
        let tiny_rows = render_visible(&mut tiny, 11, 5);
        let tiny_joined = tiny_rows.join("\n");
        assert!(
            tiny_joined.contains("esc로 닫기") || tiny_joined.contains("esc"),
            "tiny picker fallback lost esc hint:\n{tiny_joined}"
        );

        // Narrow 44x18 `/links` preview sizes to wrapped rows so both the full URL tail and open hint fit.
        let long_url = "https://ko.wikipedia.org/wiki/%EB%8C%80%ED%95%9C%EB%AF%BC%EA%B5%AD_%EC%84%9C%EC%9A%B8";
        let open_hint = "enter를 누르면 기본 브라우저에서 엽니다";
        let mut links_picker = Picker::new(
            Kind::Links,
            "링크",
            vec![Row::new(long_url, long_url).with_preview(vec![long_url.to_string(), open_hint.to_string()])],
            "없음",
        );
        links_picker.set_language(Language::Ko);
        let link_rows = render_visible(&mut links_picker, 44, 18);
        let link_joined = link_rows.join("\n");
        let preview_lines: Vec<String> = link_rows
            .iter()
            .skip_while(|row| !row.contains("│────"))
            .skip(1)
            .take_while(|row| !row.contains('╰'))
            .map(|row| {
                row.trim()
                    .trim_start_matches('│')
                    .trim_end_matches('│')
                    .trim()
                    .to_string()
            })
            .collect();
        let preview_compact: String = preview_lines.concat();
        assert!(
            preview_compact.contains(long_url)
                && preview_compact.contains("enter를 누르면 기본 브라우저에서엽니다")
                && preview_lines.iter().all(|line| !line.contains('…')),
            "narrow links preview must size to wrapped rows without truncating URL tail or hint:\n{link_joined}"
        );

        // Unsanitized ANSI/control escapes in row label, detail, and picker errors are stripped before drawing.
        let mut ansi_picker = Picker::new(
            Kind::Queue,
            "대기",
            vec![Row::new("\x1b[31m한글\x1b[0m제목\x07", "k1").with_detail("1/1\x1b[32m!\x1b[0m")],
            "비어 있음",
        );
        let ansi_rows = render_visible(&mut ansi_picker, 44, 10).join("\n");
        assert!(
            ansi_rows.contains("한글제목")
                && ansi_rows.contains("1/1!")
                && !ansi_rows.contains("[31m")
                && !ansi_rows.contains("[32m"),
            "row label/detail leaked ANSI escapes:\n{ansi_rows}"
        );
        let mut ansi_err = Picker::loading(Kind::Models, "Models", "empty");
        ansi_err.fail("\x1b[31m오류\x1b[0m\x07발생");
        let ansi_err_rows = render_visible(&mut ansi_err, 44, 10).join("\n");
        assert!(
            ansi_err_rows.contains("오류 발생") && !ansi_err_rows.contains("[31m"),
            "picker error leaked ANSI escapes:\n{ansi_err_rows}"
        );
    }
}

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
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::picker::{Kind, Picker, Row};
use crate::fuzzy::{self, Match};
use crate::theme::{Symbols, Theme};
use crate::tool_line::truncate_cells;
use crate::wrap::wrap_line;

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
    panel_sized(area, rows.saturating_add(4))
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
    let plain = panel_sized(area, rows.saturating_add(4));
    if block == 0 || area.width < 12 || area.height < 5 {
        return (plain, 0);
    }
    let rect = panel_sized(area, rows.saturating_add(4).saturating_add(block));
    // Inside the border the filter line and the footer take one row each, so
    // the list and the preview share what is left. The list keeps up to three
    // rows — all of them, when it has fewer — before the preview gets space.
    let shared = usize::from(rect.height).saturating_sub(4);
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
    if area.width < 12 || area.height < 5 {
        // No room for a border and one row. The list still owns every key, so
        // it says it is there instead of disappearing and swallowing them.
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                " list hidden: window too small, esc closes",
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
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.core.border))
        .title(Span::styled(
            format!(" {} {} ", symbols.bullet, picker.title()),
            Style::default().fg(theme.core.accent),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if inner.width == 0 || inner.height < 3 {
        return;
    }
    // A pane that came up shorter than the preview was sized for gives the
    // preview up before it gives up a list row.
    let preview = preview.min(usize::from(inner.height).saturating_sub(2 + rows.clamp(1, MIN_LIST_ROWS)));
    let list_rows = usize::from(inner.height).saturating_sub(2 + preview);
    let [filter_area, list_area, preview_area, footer_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(rows_cells(list_rows)),
        Constraint::Length(rows_cells(preview)),
        Constraint::Length(1),
    ])
    .areas(inner);

    let (filter, style) = if picker.filter().is_empty() {
        ("type to filter".to_string(), Style::default().fg(theme.core.muted))
    } else {
        (picker.filter().to_string(), Style::default().fg(theme.core.text))
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" filter: ", Style::default().fg(theme.core.muted)),
            Span::styled(filter, style),
        ])),
        filter_area,
    );

    picker.set_page(list_area.height as usize);
    if picker.visible_indices().is_empty() {
        // An empty filter result says why it is empty; the preview is not drawn
        // at all, so no row that the filter removed can leave its words behind.
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {}", picker.empty_text()),
                Style::default().fg(theme.core.muted),
            ))),
            list_area,
        );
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
            ));
        }
        frame.render_widget(Paragraph::new(lines), list_area);
    }

    if preview > 0 {
        render_preview(frame, preview_area, picker, theme, symbols);
    }

    let footer = if picker.visible_indices().is_empty() {
        " esc close".to_string()
    } else if picker.kind() == Kind::Jobs {
        // The job rows describe running work: the keys that act on one are the
        // ones named here, because the list itself changes nothing.
        format!(
            " {}/{} · delete cancel terminal · esc close · ↑↓ move · type to filter",
            picker.selection() + 1,
            picker.visible_indices().len()
        )
    } else if picker.kind() == Kind::Queue {
        // The queue's rows are edited rather than chosen, so the footer names
        // the keys that change them instead of the one that would select.
        format!(
            " {}/{} · enter edit · delete remove · alt+↑↓ move · esc close · type to filter",
            picker.selection() + 1,
            picker.visible_indices().len()
        )
    } else if picker.kind() == Kind::Todos {
        // Same rule for the todo list: its rows are changed in place, and the
        // keys that do it are the ones the footer names.
        format!(
            " {}/{} · enter done/reopen · delete cancel · esc close · type to filter",
            picker.selection() + 1,
            picker.visible_indices().len()
        )
    } else if picker.kind() == Kind::Sessions {
        // A session row is pinned where it is read, so the key belongs beside
        // the one that would attach: no id has to be remembered to keep a
        // session at the top. Archiving is a key on the same list, so the
        // footer names both.
        format!(
            " {}/{} · enter attach · ctrl-p pin/unpin · ctrl+a archive · esc close · ↑↓ move · type to filter",
            picker.selection() + 1,
            picker.visible_indices().len()
        )
    } else {
        let action = match picker.kind() {
            Kind::ArchivedSessions => "enter restore",
            _ => "enter select",
        };
        format!(
            " {}/{} · {action} · esc close · ↑↓ move · type to filter",
            picker.selection() + 1,
            picker.visible_indices().len()
        )
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(footer, Style::default().fg(theme.core.muted)))),
        footer_area,
    );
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
        Paragraph::new(Line::from(Span::styled(rule, Style::default().fg(theme.core.border)))),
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
        rows.push(cut_row(last, width));
    }
    frame.render_widget(Paragraph::new(rows), body);
}

/// Cut one wrapped row to leave room for the mark that says it continues.
fn cut_row(row: Line<'static>, width: usize) -> Line<'static> {
    let budget = width.saturating_sub(1).max(1);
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
    spans.push(Span::styled("…", last));
    Line::from(spans)
}

/// Static spaces for right-aligning detail columns without heap allocation.
const PAD_SPACES: &str = "                                                                                                                                ";

/// One row as it is drawn: the label, the marker for the row in force, and the
/// second column.
///
/// The second column is flush with the row's right edge, so the times read down
/// the list instead of starting wherever the name before them ended; the label
/// is cut to leave it that room. A pane too narrow for both keeps the name and
/// drops the second column, because the name is what a row is chosen by, and a
/// clipped time says less than a clipped name.
fn row_line(row: &Row, chosen: bool, filter: &str, theme: &Theme, symbols: Symbols, width: u16) -> Line<'static> {
    let base = if chosen {
        Style::default()
            .fg(theme.core.text)
            .bg(theme.prompt.selected_bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.core.text)
    };
    // The mark is the one a chosen value carries in the argument list over the
    // draft, so the same choice looks the same in both places and never like
    // the input line's prompt. It is drawn even where the theme's selection
    // background is not: a terminal without colour or with the `ascii` symbols
    // still shows which row `enter` would take.
    let lead: std::borrow::Cow<'static, str> = match (chosen, symbols.value_marker) {
        (true, "▸") => std::borrow::Cow::Borrowed(" ▸ "),
        (true, ">") => std::borrow::Cow::Borrowed(" > "),
        (false, "▸" | ">") => std::borrow::Cow::Borrowed("   "),
        (true, marker) => std::borrow::Cow::Owned(format!(" {marker} ")),
        (false, marker) => std::borrow::Cow::Owned(" ".repeat(marker.chars().count() + 2)),
    };
    let lead_width = UnicodeWidthStr::width(lead.as_ref());
    let pinned = if row.pinned { " (pinned)" } else { "" };
    let pinned_width = if row.pinned { 9 } else { 0 };
    let current = if row.current { " (current)" } else { "" };
    let current_width = if row.current { 10 } else { 0 };
    let available = usize::from(width).saturating_sub(lead_width);
    let name_room = available.saturating_sub(pinned_width + current_width);
    let detail_width = UnicodeWidthStr::width(row.detail.as_str());
    let column = if detail_width > 0 && name_room > detail_width + COLUMN_GAP + MIN_LABEL {
        Some(detail_width + COLUMN_GAP)
    } else {
        None
    };
    let label_room = column.map_or(name_room, |column| name_room - column);
    let full_label_width = if row.label.is_ascii() {
        row.label.len()
    } else {
        UnicodeWidthStr::width(row.label.as_str())
    };
    let (label, label_width): (std::borrow::Cow<'_, str>, usize) = if full_label_width <= label_room {
        (std::borrow::Cow::Borrowed(row.label.as_str()), full_label_width)
    } else {
        let cut = truncate_cells(&row.label, label_room);
        let cut_width = UnicodeWidthStr::width(cut.as_str());
        (std::borrow::Cow::Owned(cut), cut_width)
    };
    // The emphasis is what makes a fuzzy hit legible: `mdl` and `model` both
    // land on `model`, and the underline says which characters the filter used.
    let matched = (!filter.is_empty()).then(|| fuzzy::find(filter, &row.label)).flatten();
    let mut spans = Vec::with_capacity(6);
    spans.push(Span::styled(lead, Style::default().fg(theme.core.accent)));
    push_label_spans(&mut spans, label, matched.as_ref(), base);
    if row.pinned {
        spans.push(Span::styled(pinned, Style::default().fg(theme.core.accent)));
    }
    if row.current {
        spans.push(Span::styled(current, Style::default().fg(theme.core.accent)));
    }
    if column.is_some() {
        // The pad is what puts the second column on the right edge; it
        // carries the row's own style so a selected row stays one block.
        let used = lead_width + label_width + pinned_width + current_width + detail_width;
        let pad = usize::from(width).saturating_sub(used);
        if pad <= PAD_SPACES.len() {
            spans.push(Span::styled(&PAD_SPACES[..pad], base));
        } else {
            spans.push(Span::styled(" ".repeat(pad), base));
        }
        let detail = if chosen {
            base
        } else {
            Style::default().fg(theme.core.muted)
        };
        spans.push(Span::styled(row.detail.clone(), detail));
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

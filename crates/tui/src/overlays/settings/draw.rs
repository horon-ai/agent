//! Drawing for the `/settings` screen, localized across all five canonical
//! languages while keeping English cell layout identical.

use std::borrow::Cow;

use horon_agent_tool_types::Language;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::daemon::{daemon_lines, draw_daemon_footer};
use super::{Mode, Row, SettingsOverlay};
use crate::i18n::{self, UiKey};
use crate::theme::{Symbols, Theme};

/// Narrowest pane the panel is drawn in; below it the overlay says where it is.
pub const MIN_WIDTH: u16 = 12;
/// Shortest pane the panel is drawn in.
pub const MIN_HEIGHT: u16 = 5;

/// Where the panel is drawn inside `area`.
///
/// It is narrower than the pane so the screen around it still shows where the
/// client is, and it stops two columns short of the pane's edges so its border
/// is never written into the terminal's last cell, which some terminals drop.
pub fn panel(area: Rect) -> Rect {
    let width = area.width.saturating_sub(4).min(76);
    let height = area.height.saturating_sub(2);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

/// Draw the overlay over `area`, returning where an open editor wants the
/// cursor.
pub fn draw(
    frame: &mut Frame<'_>,
    area: Rect,
    overlay: &SettingsOverlay,
    theme: &Theme,
    symbols: Symbols,
) -> Option<(u16, u16)> {
    let lang = overlay.language();
    let detected = overlay.detected_language();

    // The overlay is modal, so the conversation behind it is not being read.
    // A transcript character left beside the panel reads as part of the screen,
    // so the whole pane is cleared and the panel is drawn on the blank area.
    frame.render_widget(Clear, area);
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        // No room for a border and one row. The overlay still owns every key,
        // so it says it is there instead of disappearing and swallowing them.
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                i18n::ui(lang, UiKey::SettingsHiddenTooSmall),
                Style::default().fg(theme.core.muted),
            ))),
            area,
        );
        return None;
    }
    let panel = panel(area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.core.border))
        .title(Span::styled(
            format!(" {} {} ", symbols.bullet, i18n::ui(lang, UiKey::SettingsTitle)),
            Style::default().fg(theme.core.accent),
        ));
    let inner = block.inner(panel);
    frame.render_widget(block, panel);
    if inner.width == 0 || inner.height < 3 {
        return None;
    }

    let [tabs_area, body_area, footer_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(1), Constraint::Length(2)]).areas(inner);

    if let Mode::Details { top } = &overlay.mode {
        draw_details(frame, inner, overlay, theme, top);
        return None;
    }

    let searching = !overlay.query.is_empty();
    let mut tabs: Vec<Span<'_>> = Vec::with_capacity(overlay.tabs.len() * 4 + if searching { 2 } else { 0 });
    for (index, tab) in overlay.tabs.iter().enumerate() {
        let style = if index == overlay.tab {
            Style::default()
                .fg(theme.core.accent)
                .add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default().fg(theme.core.muted)
        };
        tabs.push(Span::styled(" ", style));
        tabs.push(Span::styled(i18n::settings_tab(lang, tab), style));
        tabs.push(Span::styled(" ", style));
        tabs.push(Span::raw(" "));
    }
    // A filter outlives the search line, and it decides which rows are on
    // screen, so the header keeps it in view: otherwise a short list with the
    // matching tab highlighted would read as the whole tab.
    if searching {
        let style = Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD);
        tabs.push(Span::styled("/", style));
        tabs.push(Span::styled(overlay.query.as_str(), style));
    }
    frame.render_widget(Line::from(tabs), tabs_area);

    let visible = body_area.height as usize;
    let mut lines: Vec<Line<'_>> = Vec::with_capacity(overlay.tab_rows.len().saturating_add(8));
    let mut selected_line = 0usize;
    if overlay.on_daemon_tab() && !searching {
        // The daemon tab is a read-only table, so it draws its own rows and
        // footer and returns before the registry path can draw a widget over
        // a value no client can change. A filter outranks it, since the query
        // names registry rows and leaves this tab with nothing to show.
        let lines = daemon_lines(overlay, theme);
        let offset = match visible {
            0 => 0,
            _ if overlay.daemon_row < visible => 0,
            _ => (overlay.daemon_row + 1 - visible) as u16,
        };
        frame.render_widget(Paragraph::new(lines).scroll((offset, 0)), body_area);
        draw_daemon_footer(frame, footer_area, overlay, theme);
        return None;
    }
    const SPACES_20: &str = "                    ";
    let mut group: Option<(&'static str, &'static str)> = None;
    for (position, row) in overlay
        .tab_rows
        .iter()
        .filter_map(|&index| overlay.rows.get(index))
        .enumerate()
    {
        // A filter puts rows from every tab in one list, so the header names
        // the tab as well: one `Content` heading under `Transcript` and another
        // under `Editor` would read as the same group twice.
        if group != Some((row.spec.ui.tab, row.spec.ui.group)) {
            let group_style = Style::default().fg(theme.core.muted).add_modifier(Modifier::BOLD);
            let group_label = i18n::settings_group(lang, row.spec.ui.group);
            let line = if searching {
                Line::from(Span::styled(
                    format!(" {} · {}", i18n::settings_tab(lang, row.spec.ui.tab), group_label),
                    group_style,
                ))
            } else {
                Line::from(vec![
                    Span::styled(" ", group_style),
                    Span::styled(group_label, group_style),
                ])
            };
            lines.push(line);
            group = Some((row.spec.ui.tab, row.spec.ui.group));
        }
        let chosen = position == overlay.row;
        if chosen {
            selected_line = lines.len();
        }
        let base = if chosen {
            Style::default()
                .fg(theme.core.text)
                .bg(theme.prompt.selected_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.core.text)
        };
        let origin = if chosen {
            Style::default()
                .fg(theme.core.text)
                .bg(theme.prompt.selected_bg)
                .add_modifier(Modifier::ITALIC)
        } else {
            Style::default().fg(theme.core.muted)
        };
        let label = i18n::setting_label(lang, row.id, row.spec.ui.label);
        let value = Span::styled(display_value(row, lang, detected), base);
        let source = Span::styled(display_source(row, lang), origin);
        let label_cells = UnicodeWidthStr::width(label);
        let spans = if label_cells <= 20 {
            vec![
                Span::styled("  ", base),
                Span::styled(label, base),
                Span::styled(&SPACES_20[..20 - label_cells], base),
                value,
                source,
            ]
        } else {
            vec![
                Span::styled("  ", base),
                Span::styled(label, base),
                Span::styled(" ", base),
                value,
                source,
            ]
        };
        lines.push(Line::from(spans));
    }
    if lines.is_empty() && searching {
        // A filter with no hit is a result, not a blank panel: the screen says
        // the query kept nothing so the row area reads as empty on purpose.
        lines.push(Line::from(Span::styled(
            i18n::ui(lang, UiKey::SettingsNothingMatches).replace("{query}", &overlay.query),
            Style::default().fg(theme.core.muted),
        )));
    }
    let offset = if visible == 0 || selected_line < visible {
        0
    } else {
        (selected_line + 1 - visible) as u16
    };
    frame.render_widget(Paragraph::new(lines).scroll((offset, 0)), body_area);

    let mut cursor = None;
    match &overlay.mode {
        Mode::Details { .. } => {} // Rendered before the list layout.
        Mode::Browse => {
            let description = overlay
                .selected()
                .map(|row| i18n::setting_description(lang, row.id, row.spec.ui.description))
                .unwrap_or_else(|| {
                    if searching {
                        i18n::ui(lang, UiKey::SettingsNoMatchSearch)
                    } else {
                        i18n::ui(lang, UiKey::SettingsNoDeclared)
                    }
                });
            let description = overlay.notice.as_deref().unwrap_or(description);
            // A filter that is still in force says so, so a short list reads as
            // the query's result rather than as the whole tab, and `esc` says
            // what it does next: clear the filter, not close the screen.
            let hint = if searching {
                i18n::ui(lang, UiKey::SettingsHintBrowseFiltered)
            } else {
                i18n::ui(lang, UiKey::SettingsHintBrowse)
            };
            frame.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::raw(" "),
                        Span::styled(description, Style::default().fg(theme.core.text)),
                    ]),
                    Line::from(Span::styled(hint, Style::default().fg(theme.core.muted))),
                ]),
                footer_area,
            );
        }
        Mode::Search => {
            let description = overlay
                .selected()
                .map(|row| i18n::setting_description(lang, row.id, row.spec.ui.description))
                .unwrap_or_else(|| i18n::ui(lang, UiKey::SettingsNoMatchSearch));
            frame.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::raw(" "),
                        Span::styled(description, Style::default().fg(theme.core.text)),
                    ]),
                    Line::from(vec![
                        Span::styled(" /", Style::default().fg(theme.core.text)),
                        Span::styled(overlay.query.as_str(), Style::default().fg(theme.core.text)),
                        Span::styled(
                            i18n::ui(lang, UiKey::SettingsHintSearch),
                            Style::default().fg(theme.core.muted),
                        ),
                    ]),
                ]),
                footer_area,
            );
            // The query is typed on the footer's second line, after the ` /`,
            // so the cursor follows the characters already typed.
            let query_width = UnicodeWidthStr::width(overlay.query.as_str());
            let x = footer_area
                .x
                .saturating_add(2)
                .saturating_add(u16::try_from(query_width).unwrap_or(u16::MAX));
            cursor = Some((x, footer_area.y.saturating_add(1)));
        }
        Mode::Pick { choices, index } => {
            let muted = Style::default().fg(theme.core.muted);
            let selected_style = Style::default()
                .fg(theme.core.text)
                .bg(theme.prompt.selected_bg)
                .add_modifier(Modifier::BOLD);
            let prefix = i18n::ui(lang, UiKey::SettingsHintPickChoose);
            let mut spans = vec![Span::styled(prefix, muted)];
            let budget = usize::from(footer_area.width)
                .saturating_sub(UnicodeWidthStr::width(prefix))
                .saturating_sub(2);
            let (start, end) = pick_window(choices, *index, budget);
            if start > 0 {
                spans.push(Span::styled("…", muted));
            }
            for (position, choice) in choices.iter().enumerate().take(end).skip(start) {
                let style = if position == *index {
                    selected_style
                } else {
                    muted
                };
                let label = if position == *index && UnicodeWidthStr::width(choice.as_str()) + 2 > budget {
                    format!(" {} ", truncate_to_width(choice, budget.saturating_sub(2)))
                } else {
                    format!(" {choice} ")
                };
                spans.push(Span::styled(label, style));
            }
            if end < choices.len() {
                spans.push(Span::styled("…", muted));
            }
            let mut second = vec![Span::styled(i18n::ui(lang, UiKey::SettingsHintPickKeys), muted)];
            if overlay.is_theme_pick() {
                second.push(Span::raw("  "));
                for color in [
                    theme.core.accent,
                    theme.core.text,
                    theme.core.muted,
                    theme.core.success,
                    theme.core.warning,
                    theme.core.error,
                ] {
                    second.push(Span::styled("██", Style::default().fg(color)));
                    second.push(Span::raw(" "));
                }
            }
            frame.render_widget(
                Paragraph::new(vec![Line::from(spans), Line::from(second)]),
                footer_area,
            );
        }
        Mode::Edit { buffer, error } => {
            let (hint, style) = match error {
                Some(error) => (error.as_str(), Style::default().fg(theme.core.error)),
                None => (
                    i18n::ui(lang, UiKey::SettingsHintEditKeys),
                    Style::default().fg(theme.core.muted),
                ),
            };
            frame.render_widget(
                Paragraph::new(vec![
                    Line::from(vec![
                        Span::raw(" "),
                        Span::styled(buffer.as_str(), Style::default().fg(theme.core.text)),
                    ]),
                    Line::from(vec![Span::raw(" "), Span::styled(hint, style)]),
                ]),
                footer_area,
            );
            let x = footer_area
                .x
                .saturating_add(1)
                .saturating_add(u16::try_from(UnicodeWidthStr::width(buffer.as_str())).unwrap_or(u16::MAX));
            cursor = Some((x, footer_area.y));
        }
    }
    cursor
}

/// The range of pick choices around `selected` that fits `budget` columns.
fn pick_window(choices: &[String], selected: usize, budget: usize) -> (usize, usize) {
    if choices.is_empty() {
        return (0, 0);
    }
    let selected = selected.min(choices.len() - 1);
    let mut start = selected;
    let mut end = selected + 1;
    let mut used = UnicodeWidthStr::width(choices[selected].as_str()) + 2;
    while start > 0 {
        let width = UnicodeWidthStr::width(choices[start - 1].as_str()) + 2;
        if used + width > budget {
            break;
        }
        start -= 1;
        used += width;
    }
    while end < choices.len() {
        let width = UnicodeWidthStr::width(choices[end].as_str()) + 2;
        if used + width > budget {
            break;
        }
        end += 1;
        used += width;
    }
    (start, end)
}

/// `text` cut to at most `width` columns, with an ellipsis when it did not fit.
fn truncate_to_width(text: &str, width: usize) -> String {
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for character in text.chars() {
        let Some(cell) = UnicodeWidthChar::width(character) else {
            continue;
        };
        if used + cell + 1 > width {
            break;
        }
        out.push(character);
        used += cell;
    }
    out.push('…');
    out
}

fn display_value<'a>(row: &'a Row, _lang: Language, detected: Language) -> Cow<'a, str> {
    if row.id == "language" {
        return Cow::Owned(i18n::format_language_value(&row.text(), detected));
    }
    if row.id == "timezone" {
        return Cow::Owned(crate::timezone::format_setting_value(&row.text()));
    }
    row.value_cow()
}

fn display_source(row: &Row, lang: Language) -> Cow<'static, str> {
    if row.id == "language" {
        return Cow::Owned(format!(
            "  {}",
            i18n::format_language_source(lang, &row.text(), &row.provenance)
        ));
    }
    if row.id == "timezone" {
        return Cow::Owned(format!(
            "  {}",
            crate::timezone::format_setting_source_in(lang, &row.text(), &row.provenance)
        ));
    }
    if lang == Language::En {
        row.source_cow()
    } else {
        Cow::Owned(format!("  {}", i18n::format_provenance(lang, &row.provenance)))
    }
}

/// A read-only snapshot of the selected key. Wrap actual terminal cells so
/// provenance paths and translated descriptions are not cut at the right edge.
fn draw_details(
    frame: &mut Frame<'_>,
    area: Rect,
    overlay: &SettingsOverlay,
    theme: &Theme,
    top: &std::cell::Cell<usize>,
) {
    let lang = overlay.language();
    let [body, footer] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
    let normal = Style::default().fg(theme.core.text);
    let muted = Style::default().fg(theme.core.muted);
    let heading = Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();
    let mut add = |label: &str, value: &str, style: Style| {
        for (index, segment) in value.split('\n').enumerate() {
            let label = if index == 0 { label.to_string() } else { String::new() };
            let line = Line::from(vec![
                Span::styled(label, muted),
                Span::styled(segment.to_string(), style),
            ]);
            lines.extend(crate::wrap::wrap_line(&line, usize::from(body.width)));
        }
    };

    if let Some(row) = overlay.selected_daemon() {
        add("", &row.label, heading);
        add("", &row.key, muted);
        add(i18n::ui(lang, UiKey::SettingsDetailEffective), &row.value, normal);
        add(
            i18n::ui(lang, UiKey::SettingsDetailSource),
            &row.source_label_in(lang),
            normal,
        );
        add(
            "",
            &i18n::ui(lang, UiKey::SettingsDaemonReadOnly).replace("{key}", &row.key),
            muted,
        );
    } else if let Some(row) = overlay.selected() {
        add("", i18n::setting_label(lang, row.id, row.spec.ui.label), heading);
        add("", row.id, muted);
        add(
            "",
            i18n::setting_description(lang, row.id, row.spec.ui.description),
            normal,
        );
        add(
            i18n::ui(lang, UiKey::SettingsDetailEffective),
            &display_value(row, lang, overlay.detected_language()),
            normal,
        );
        let source = overlay
            .daemon()
            .rows()
            .iter()
            .find(|item| item.key == row.id)
            .filter(|_| crate::settings::registry::daemon_editable(row.id).is_some())
            .map(|item| Cow::Owned(item.source_label_in(lang)))
            .unwrap_or_else(|| display_source(row, lang));
        add(i18n::ui(lang, UiKey::SettingsDetailSource), source.trim(), normal);
        let daemon_owned = crate::settings::registry::daemon_editable(row.id).is_some();
        let tune = horon_agent_sdk::MEMORY_SETTINGS
            .iter()
            .find(|setting| setting.key == row.id);
        if !daemon_owned || tune.is_some() {
            let default = Row {
                value: row.spec.default_value(),
                ..row.clone()
            };
            add(i18n::ui(lang, UiKey::SettingsDetailDefault), &default.text(), normal);
        }
        let input = match tune.map(|setting| setting.kind) {
            Some(horon_agent_sdk::MemorySettingKind::Integer { min, max, .. }) => format!("{min}–{max}"),
            _ => row.spec.kind.label(),
        };
        add(i18n::ui(lang, UiKey::SettingsDetailInput), &input, normal);
        if !row.spec.env.is_empty() {
            add(i18n::ui(lang, UiKey::SettingsDetailEnvironment), row.spec.env, normal);
        }
        add(
            i18n::ui(lang, UiKey::SettingsDetailWrites),
            if daemon_owned {
                "daemon config.toml"
            } else {
                "$HORON_HOME/tui.toml"
            },
            normal,
        );
    }

    let screen_rows = usize::from(body.height);
    top.set(top.get().min(lines.len().saturating_sub(screen_rows)));
    let visible = lines.into_iter().skip(top.get()).take(screen_rows).collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(visible), body);
    frame.render_widget(
        Paragraph::new(i18n::ui(lang, UiKey::SettingsDetailKeys)).style(muted),
        footer,
    );
}

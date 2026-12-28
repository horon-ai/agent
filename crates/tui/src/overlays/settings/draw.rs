//! Drawing for the `/settings` screen, localized across all five canonical
//! languages while keeping English cell layout identical.

use std::borrow::Cow;

use horon_agent_tool_types::Language;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::daemon::{daemon_footer_text, daemon_lines, draw_daemon_footer};
use super::{Mode, Row, SettingsOverlay};
use crate::i18n::{self, UiKey};
use crate::look;
use crate::overlays::frame;
use crate::settings::SettingValue;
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
    let height = area.height.saturating_sub(2).max(MIN_HEIGHT).min(area.height);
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
        let hidden = crate::wrap::wrap_line(
            &Line::from(Span::styled(
                i18n::ui(lang, UiKey::SettingsHiddenTooSmall),
                Style::default().fg(theme.core.muted),
            )),
            usize::from(area.width).max(1),
        );
        frame.render_widget(Paragraph::new(hidden), area);
        return None;
    }
    let panel = panel(area);
    let compact = panel.height.saturating_sub(2) <= 3;
    let searching = !overlay.query.is_empty();
    let daemon_view = overlay.on_daemon_tab() && !searching;
    // The keys that work on this screen are written into the bottom border; a
    // mode that types into the footer keeps its hint beside what is typed.
    // At compact height (`inner.height == 3`), interactive modes collapse to
    // one footer row so the selected setting stays visible above it, and move
    // their second-line hint or validation error into the bottom border.
    let (hints, hint_style, footer_rows) = match &overlay.mode {
        Mode::Details { .. } => (
            i18n::ui(lang, UiKey::SettingsDetailKeys),
            Style::default().fg(theme.core.muted),
            0,
        ),
        Mode::Browse if daemon_view => (
            i18n::ui(lang, UiKey::SettingsDaemonFooterKeys),
            Style::default().fg(theme.core.muted),
            1,
        ),
        Mode::Browse if searching => (
            i18n::ui(lang, UiKey::SettingsHintBrowseFiltered),
            Style::default().fg(theme.core.muted),
            1,
        ),
        Mode::Browse => (
            i18n::ui(lang, UiKey::SettingsHintBrowse),
            Style::default().fg(theme.core.muted),
            1,
        ),
        Mode::Search if compact => (
            i18n::ui(lang, UiKey::SettingsHintSearch),
            Style::default().fg(theme.core.muted),
            1,
        ),
        Mode::Pick { .. } if compact => (
            i18n::ui(lang, UiKey::SettingsHintPickKeys),
            Style::default().fg(theme.core.muted),
            1,
        ),
        Mode::Edit { error, .. } if compact => match error.as_deref() {
            Some(error) => (error, Style::default().fg(theme.core.error), 1),
            None => (
                i18n::ui(lang, UiKey::SettingsHintEditKeys),
                Style::default().fg(theme.core.muted),
                1,
            ),
        },
        _ => ("", Style::default().fg(theme.core.muted), 2),
    };
    let inner = frame::draw_with_hint_style(
        frame,
        panel,
        i18n::ui(lang, UiKey::SettingsTitle),
        hints,
        hint_style,
        theme,
        &symbols,
    );
    if inner.width == 0 || inner.height < 3 {
        return None;
    }

    if let Mode::Details { top } = &overlay.mode {
        draw_details(frame, inner, overlay, theme, top);
        return None;
    }

    let [tabs_area, body_area, footer_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(footer_rows),
    ])
    .areas(inner);

    let tab_labels: Vec<&str> = overlay.tabs.iter().map(|tab| i18n::settings_tab(lang, tab)).collect();
    let tab_widths: Vec<usize> = tab_labels
        .iter()
        .map(|label| UnicodeWidthStr::width(*label) + 3)
        .collect();
    let all_tabs_width: usize = tab_widths.iter().sum();
    let view_width = usize::from(tabs_area.width);
    let query_width = if searching {
        1 + UnicodeWidthStr::width(overlay.query.as_str())
    } else {
        0
    };
    let mut tabs: Vec<Span<'static>> = Vec::with_capacity(overlay.tabs.len() * 4 + if searching { 2 } else { 0 });
    if searching && all_tabs_width + query_width > view_width {
        let style = Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD);
        tabs.push(Span::styled(" /", style));
        tabs.push(Span::styled(overlay.query.clone(), style));
    } else {
        let mut first_tab = 0usize;
        if !searching {
            let active = overlay.tab.min(tab_widths.len().saturating_sub(1));
            let mut span_width: usize = tab_widths[..=active].iter().sum();
            while first_tab < active && span_width > view_width {
                span_width = span_width.saturating_sub(tab_widths[first_tab]);
                first_tab += 1;
            }
        }
        for (index, label) in tab_labels.iter().enumerate().skip(first_tab) {
            let style = if index == overlay.tab {
                theme.selected().fg(theme.core.accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.core.muted)
            };
            tabs.push(Span::styled(" ", style));
            tabs.push(Span::styled(*label, style));
            tabs.push(Span::styled(" ", style));
            tabs.push(Span::raw(" "));
        }
        // A filter outlives the search line, and it decides which rows are on
        // screen, so the header keeps it in view: otherwise a short list with the
        // matching tab highlighted would read as the whole tab.
        if searching {
            let style = Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD);
            tabs.push(Span::styled("/", style));
            tabs.push(Span::styled(overlay.query.clone(), style));
        }
    }
    frame.render_widget(
        Line::from(look::truncate_spans(tabs, view_width, symbols.ellipsis)),
        tabs_area,
    );

    let visible = body_area.height as usize;
    let mut lines: Vec<Line<'_>> = Vec::with_capacity(overlay.tab_rows.len().saturating_add(8));
    let mut selected_line = 0usize;
    if daemon_view {
        // The daemon tab is a read-only table, so it draws its own rows. While
        // browsing, it also draws its own footer and returns early; pressing `/`
        // enters `Mode::Search` and falls through so the search bar and cursor
        // render cleanly while the daemon rows remain visible until a query is typed.
        let lines = daemon_lines(overlay, theme, &symbols, body_area.width);
        let offset = match visible {
            0 => 0,
            _ if overlay.daemon_row < visible => 0,
            _ => (overlay.daemon_row + 1 - visible) as u16,
        };
        frame.render_widget(Paragraph::new(lines).scroll((offset, 0)), body_area);
        if matches!(overlay.mode, Mode::Browse) {
            draw_daemon_footer(frame, footer_area, overlay, theme, &symbols);
            return None;
        }
    } else {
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
                        format!(
                            " {} {} {}",
                            i18n::settings_tab(lang, row.spec.ui.tab),
                            symbols.separator,
                            group_label
                        ),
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
            let selected = theme.selected();
            let base = if chosen {
                selected.fg(theme.core.text).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.core.text)
            };
            let origin = if chosen {
                selected.fg(theme.core.text).add_modifier(Modifier::ITALIC)
            } else {
                Style::default().fg(theme.core.muted)
            };
            let value_style = base.fg(theme.core.accent);
            let label = i18n::setting_label(lang, row.id, row.spec.ui.label);
            // A switch shows its box and its word, so the state is never colour alone.
            let mark = match &row.value {
                SettingValue::Bool(true) => format!("{} ", symbols.check_on),
                SettingValue::Bool(false) => format!("{} ", symbols.check_off),
                _ => String::new(),
            };
            let value = Span::styled(format!("{mark}{}", display_value(row, lang, detected)), value_style);
            let source = Span::styled(display_source(row, lang), origin);
            let label_cells = UnicodeWidthStr::width(label);
            let mut spans = if chosen {
                vec![
                    Span::styled(symbols.rail, selected.fg(theme.core.accent)),
                    Span::styled(" ", base),
                ]
            } else {
                vec![Span::raw(" ".repeat(UnicodeWidthStr::width(symbols.rail) + 1))]
            };
            spans.push(Span::styled(label, base));
            spans.push(Span::styled(
                if label_cells < 20 {
                    &SPACES_20[..20 - label_cells]
                } else {
                    " "
                },
                base,
            ));
            spans.push(value);
            spans.push(source);
            let mut spans = look::truncate_spans(spans, usize::from(body_area.width), symbols.ellipsis);
            if chosen {
                // The selected style runs to the edge, so the row reads as one block.
                let used = look::spans_width(&spans);
                let pad = usize::from(body_area.width).saturating_sub(used);
                spans.push(Span::styled(crate::wrap::padding(pad).content, base));
            }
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
    }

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
            // One row: a longer description ends in the ellipsis, and `F1`
            // shows it whole.
            let description = crate::look::truncate_text(
                description,
                usize::from(footer_area.width.saturating_sub(1)),
                symbols.ellipsis,
            );
            // A filter that is still in force says so in the border's hint, so a
            // short list reads as the query's result rather than as the whole
            // tab, and `esc` says what it does next: clear the filter, not
            // close the screen.
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::raw(" "),
                    Span::styled(description, Style::default().fg(theme.core.text)),
                ])),
                footer_area,
            );
        }
        Mode::Search => {
            let query_budget = usize::from(footer_area.width).saturating_sub(2);
            let shown_query =
                crate::overlays::picker_draw::truncate_tail(overlay.query.as_str(), query_budget, symbols.ellipsis);
            let shown_width = UnicodeWidthStr::width(shown_query.as_str());
            if footer_area.height <= 1 {
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(" /", Style::default().fg(theme.core.text)),
                        Span::styled(shown_query, Style::default().fg(theme.core.text)),
                    ])),
                    footer_area,
                );
                let x = footer_area
                    .x
                    .saturating_add(2)
                    .saturating_add(u16::try_from(shown_width).unwrap_or(u16::MAX))
                    .min(footer_area.right().saturating_sub(1));
                cursor = Some((x, footer_area.y));
            } else {
                let raw_description: Cow<'_, str> = if daemon_view {
                    Cow::Owned(daemon_footer_text(overlay))
                } else {
                    Cow::Borrowed(
                        overlay
                            .selected()
                            .map(|row| i18n::setting_description(lang, row.id, row.spec.ui.description))
                            .unwrap_or_else(|| i18n::ui(lang, UiKey::SettingsNoMatchSearch)),
                    )
                };
                let description = crate::look::truncate_text(
                    raw_description.as_ref(),
                    usize::from(footer_area.width.saturating_sub(1)),
                    symbols.ellipsis,
                )
                .into_owned();
                let hint_budget = query_budget.saturating_sub(shown_width);
                let search_hint = if hint_budget > 0 {
                    crate::look::truncate_text(i18n::ui(lang, UiKey::SettingsHintSearch), hint_budget, symbols.ellipsis)
                } else {
                    Cow::Borrowed("")
                };
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::from(vec![
                            Span::raw(" "),
                            Span::styled(description, Style::default().fg(theme.core.text)),
                        ]),
                        Line::from(vec![
                            Span::styled(" /", Style::default().fg(theme.core.text)),
                            Span::styled(shown_query, Style::default().fg(theme.core.text)),
                            Span::styled(search_hint, Style::default().fg(theme.core.muted)),
                        ]),
                    ]),
                    footer_area,
                );
                let x = footer_area
                    .x
                    .saturating_add(2)
                    .saturating_add(u16::try_from(shown_width).unwrap_or(u16::MAX))
                    .min(footer_area.right().saturating_sub(1));
                cursor = Some((x, footer_area.y.saturating_add(1)));
            }
        }
        Mode::Pick { choices, index } => {
            let muted = Style::default().fg(theme.core.muted);
            let selected_style = theme.selected().fg(theme.core.text).add_modifier(Modifier::BOLD);
            let prefix = i18n::ui(lang, UiKey::SettingsHintPickChoose);
            let mut spans = vec![Span::styled(prefix, muted)];
            let mark = UnicodeWidthStr::width(symbols.ellipsis);
            let budget = usize::from(footer_area.width)
                .saturating_sub(UnicodeWidthStr::width(prefix))
                .saturating_sub(2 * mark);
            let (start, end) = pick_window(choices, *index, budget);
            if start > 0 {
                spans.push(Span::styled(symbols.ellipsis, muted));
            }
            for (position, choice) in choices.iter().enumerate().take(end).skip(start) {
                let style = if position == *index { selected_style } else { muted };
                let label = if position == *index && UnicodeWidthStr::width(choice.as_str()) + 2 > budget {
                    format!(
                        " {} ",
                        look::truncate_text(choice, budget.saturating_sub(2), symbols.ellipsis)
                    )
                } else {
                    format!(" {choice} ")
                };
                spans.push(Span::styled(label, style));
            }
            if end < choices.len() {
                spans.push(Span::styled(symbols.ellipsis, muted));
            }
            if footer_area.height <= 1 {
                frame.render_widget(Paragraph::new(Line::from(spans)), footer_area);
            } else {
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
                        second.push(Span::styled(symbols.bar_full.repeat(2), Style::default().fg(color)));
                        second.push(Span::raw(" "));
                    }
                }
                frame.render_widget(Paragraph::new(vec![Line::from(spans), Line::from(second)]), footer_area);
            }
        }
        Mode::Edit { buffer, error } => {
            let input_budget = usize::from(footer_area.width).saturating_sub(1);
            let shown_buffer =
                crate::overlays::picker_draw::truncate_tail(buffer.as_str(), input_budget, symbols.ellipsis);
            let shown_width = UnicodeWidthStr::width(shown_buffer.as_str());
            if footer_area.height <= 1 {
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::raw(" "),
                        Span::styled(shown_buffer, Style::default().fg(theme.core.text)),
                    ])),
                    footer_area,
                );
            } else {
                let (hint, style) = match error {
                    Some(error) => (error.as_str(), Style::default().fg(theme.core.error)),
                    None => (
                        i18n::ui(lang, UiKey::SettingsHintEditKeys),
                        Style::default().fg(theme.core.muted),
                    ),
                };
                let hint = crate::look::truncate_text(hint, input_budget, symbols.ellipsis);
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::from(vec![
                            Span::raw(" "),
                            Span::styled(shown_buffer, Style::default().fg(theme.core.text)),
                        ]),
                        Line::from(vec![Span::raw(" "), Span::styled(hint, style)]),
                    ]),
                    footer_area,
                );
            }
            let x = footer_area
                .x
                .saturating_add(1)
                .saturating_add(u16::try_from(shown_width).unwrap_or(u16::MAX))
                .min(footer_area.right().saturating_sub(1));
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

fn display_value<'a>(row: &'a Row, lang: Language, detected: Language) -> Cow<'a, str> {
    if row.id == "language" {
        return Cow::Owned(i18n::format_language_value(&row.text(), detected));
    }
    if row.id == "timezone" {
        return Cow::Owned(crate::timezone::format_setting_value(&row.text()));
    }
    let raw = row.value_cow();
    if let Some(localized) = i18n::session_format::format_daemon_placeholder(lang, raw.as_ref()) {
        return Cow::Borrowed(localized);
    }
    raw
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
    let body = area;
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
        add("", &i18n::daemon_catalog::label(lang, &row.key, &row.label), heading);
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
            _ => i18n::session_format::format_setting_kind(lang, row.spec.kind),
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
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use super::*;
    use crate::theme::{ColorDepth, SymbolPreset};

    fn render(overlay: &SettingsOverlay, preset: SymbolPreset, depth: ColorDepth) -> Buffer {
        let theme = crate::theme::depth::adapt(&Theme::default(), depth);
        let mut terminal = Terminal::new(TestBackend::new(90, 28)).expect("terminal");
        terminal
            .draw(|frame| {
                draw(frame, frame.area(), overlay, &theme, preset.symbols());
            })
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    fn rows(buffer: &Buffer) -> Vec<String> {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    fn overlay() -> SettingsOverlay {
        SettingsOverlay::new(std::path::PathBuf::new())
    }

    #[test]
    fn the_title_and_the_browse_keys_sit_in_the_border() {
        let buffer = render(&overlay(), SymbolPreset::Unicode, ColorDepth::TrueColor);
        let rows = rows(&buffer);
        assert!(rows.iter().any(|row| row.contains("╭─ Settings ")), "{rows:?}");
        let bottom = rows.iter().find(|row| row.contains('╰')).expect("bottom border");
        assert!(bottom.contains("F1 details  / search"), "{bottom:?}");
    }

    #[test]
    fn the_selected_tab_is_bold_accent_on_the_selected_background_and_the_row_has_a_rail() {
        let theme = Theme::default();
        let buffer = render(&overlay(), SymbolPreset::Unicode, ColorDepth::TrueColor);
        let panel = panel(Rect::new(0, 0, 90, 28));
        let first_tab = &buffer[(panel.x + 2, panel.y + 1)];
        assert_eq!(first_tab.fg, theme.core.accent);
        assert_eq!(first_tab.bg, theme.prompt.selected_bg);
        assert!(first_tab.modifier.contains(Modifier::BOLD));
        let rows = rows(&buffer);
        assert!(rows.iter().any(|row| row.contains("│▌ ")), "{rows:?}");
    }

    #[test]
    fn without_colours_the_selected_row_and_tab_are_reversed_and_keep_their_rail() {
        let buffer = render(&overlay(), SymbolPreset::Unicode, ColorDepth::None);
        let panel = panel(Rect::new(0, 0, 90, 28));
        assert!(buffer[(panel.x + 2, panel.y + 1)].modifier.contains(Modifier::REVERSED));
        let (y, row) = rows(&buffer)
            .into_iter()
            .enumerate()
            .find(|(_, row)| row.contains("│▌ "))
            .expect("the chosen row");
        let x = row.chars().position(|c| c == '▌').expect("rail") as u16;
        assert!(buffer[(x + 4, y as u16)].modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn switches_show_their_box_and_their_word_in_every_preset() {
        let mut overlay = overlay();
        let mut seen: Vec<(String, String)> = Vec::new();
        for _ in 0..overlay.tabs.len() {
            for (preset, on, off) in [
                (SymbolPreset::Unicode, "☑ true", "☐ false"),
                (SymbolPreset::Ascii, "[x] true", "[ ] false"),
            ] {
                let text = rows(&render(&overlay, preset, ColorDepth::TrueColor)).join("\n");
                if text.contains(on) || text.contains(off) {
                    seen.push((format!("{preset:?}"), "switch".to_string()));
                }
            }
            overlay.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        }
        assert!(
            seen.iter().any(|(preset, _)| preset == "Unicode") && seen.iter().any(|(preset, _)| preset == "Ascii"),
            "{seen:?}"
        );
    }

    #[test]
    fn the_ascii_preset_draws_a_plain_box_around_the_screen() {
        let rows = rows(&render(&overlay(), SymbolPreset::Ascii, ColorDepth::TrueColor));
        assert!(rows.iter().any(|row| row.contains("+- Settings -")), "{rows:?}");
        assert!(rows.iter().any(|row| row.contains("|| ")), "{rows:?}");
    }

    #[test]
    fn theme_choices_skips_directories_and_korean_edit_errors_localize() {
        let dir = tempfile::TempDir::new().expect("temp themes dir");
        std::fs::create_dir(dir.path().join("fake_dir.json")).expect("bogus directory");
        std::fs::write(dir.path().join("custom_ko.json"), "{}").expect("regular theme file");

        let mut overlay = SettingsOverlay::new(dir.path().to_path_buf());
        overlay.set_language(Language::Ko, Language::Ko);

        // Search `theme` and open the theme pick list; bogus directory must be absent.
        for ch in "/theme".chars() {
            overlay.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        overlay.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        overlay.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let Mode::Pick { choices, .. } = &overlay.mode else {
            panic!("expected theme pick list");
        };
        assert!(choices.iter().any(|name| name == "custom_ko"), "{choices:?}");
        assert!(!choices.iter().any(|name| name == "fake_dir"), "{choices:?}");

        // Esc pick list, Esc search filter, then submit an out-of-range number for `motion.spinner_interval`.
        overlay.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        overlay.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        for ch in "/motion.spinner_interval".chars() {
            overlay.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        overlay.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        overlay.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        for ch in "99999".chars() {
            overlay.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        overlay.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let Mode::Edit {
            error: Some(ko_err), ..
        } = &overlay.mode
        else {
            panic!("expected Korean validation error, got {:?}", overlay.mode);
        };
        assert_eq!(ko_err, "스피너 간격 항목은 40∼2000 범위의 정수가 필요합니다");

        // English keeps exact existing error wording.
        overlay.set_language(Language::En, Language::En);
        overlay.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let Mode::Edit {
            error: Some(en_err), ..
        } = &overlay.mode
        else {
            panic!("expected English validation error, got {:?}", overlay.mode);
        };
        assert_eq!(en_err, "Spinner interval needs a whole number from 40 to 2000");
    }

    #[test]
    fn short_settings_pane_renders_rows_at_min_height_and_wraps_hidden_notice_below() {
        let mut overlay = SettingsOverlay::new(std::path::PathBuf::from("/nonexistent"));
        overlay.set_language(Language::Ko, Language::Ko);
        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();

        let render_visible = |width: u16, height: u16| -> String {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
            terminal
                .draw(|frame| {
                    let _ = draw(frame, frame.area(), &overlay, &theme, symbols);
                })
                .expect("draw");
            let buffer = terminal.backend().buffer();
            (0..height)
                .map(|y| {
                    let mut line = String::new();
                    let mut x = 0u16;
                    while x < width {
                        let sym = buffer[(x, y)].symbol();
                        let w = UnicodeWidthStr::width(sym).max(1);
                        line.push_str(sym);
                        x = x.saturating_add(u16::try_from(w).unwrap_or(1));
                    }
                    line
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        // At 24x6 (inner height 3 via clamped panel), tabs and a row render instead of a blank box.
        let compact = render_visible(24, 6);
        assert!(compact.contains("설정"), "missing title:\n{compact}");
        assert!(compact.contains("화면"), "missing active tab at 24x6:\n{compact}");
        assert!(compact.contains("TUI 언어"), "missing setting row at 24x6:\n{compact}");

        // Below MIN_HEIGHT (24x4), the hidden notice wraps so `esc로 닫기` stays visible.
        let hidden = render_visible(24, 4);
        assert!(
            hidden.contains("설정 숨김") && hidden.contains("esc로 닫기"),
            "hidden notice lost esc hint at 24x4:\n{hidden}"
        );
    }

    #[test]
    fn compact_settings_modes_keep_body_row_hints_errors_and_cursor_inside_panel() {
        let mut overlay = SettingsOverlay::new(std::path::PathBuf::from("/nonexistent"));
        overlay.set_language(Language::Ko, Language::Ko);
        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();

        let render_compact =
            |overlay: &SettingsOverlay, width: u16, height: u16| -> (String, Option<(u16, u16)>, Buffer) {
                let mut cursor = None;
                let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
                terminal
                    .draw(|frame| {
                        cursor = draw(frame, frame.area(), overlay, &theme, symbols);
                    })
                    .expect("draw");
                let buffer = terminal.backend().buffer().clone();
                let text = (0..height)
                    .map(|y| {
                        let mut line = String::new();
                        let mut x = 0u16;
                        while x < width {
                            let sym = buffer[(x, y)].symbol();
                            let w = UnicodeWidthStr::width(sym).max(1);
                            line.push_str(sym);
                            x = x.saturating_add(u16::try_from(w).unwrap_or(1));
                        }
                        line
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (text, cursor, buffer)
            };

        // Mode::Search at 30x6 (inner height 3): query line and cursor stay inside footer row, never on border.
        for ch in "/motion.spinner_interval".chars() {
            overlay.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        let (search_text, search_cursor, _) = render_compact(&overlay, 30, 6);
        let panel_rect = panel(Rect::new(0, 0, 30, 6));
        assert!(
            search_text.contains("스피너 간격"),
            "search body row hidden:\n{search_text}"
        );
        assert!(search_text.contains("interval"), "search tail missing:\n{search_text}");
        let (cx, cy) = search_cursor.expect("search cursor");
        assert!(
            cx < panel_rect.right() - 1,
            "search cursor escaped right border: {cx} vs {panel_rect:?}"
        );
        assert!(
            cy < panel_rect.bottom() - 1,
            "search cursor landed on bottom border: {cy} vs {panel_rect:?}"
        );

        // Commit search -> Enter Mode::Edit, submit invalid number, check error appears in bottom border in red!
        overlay.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        overlay.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        for ch in "99999999999999999999".chars() {
            overlay.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        overlay.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let (edit_text, edit_cursor, edit_buf) = render_compact(&overlay, 34, 6);
        let edit_panel = panel(Rect::new(0, 0, 34, 6));
        assert!(edit_text.contains("스피너 간격"), "edit body row hidden:\n{edit_text}");
        assert!(edit_text.contains("999999"), "edit tail missing:\n{edit_text}");
        assert!(
            edit_text.contains("스피너 간격 항목은"),
            "compact edit error hidden:\n{edit_text}"
        );
        let (ex, ey) = edit_cursor.expect("edit cursor");
        assert!(
            ex < edit_panel.right() - 1,
            "edit cursor escaped right border: {ex} vs {edit_panel:?}"
        );
        assert_eq!(ey, edit_panel.bottom() - 2);
        // Bottom border error text uses error colour.
        assert_eq!(
            edit_buf[(edit_panel.x + 3, edit_panel.bottom() - 1)].fg,
            theme.core.error
        );
    }

    #[test]
    fn pressing_slash_on_daemon_tab_shows_search_prompt_and_cursor() {
        let mut overlay = SettingsOverlay::new(std::path::PathBuf::from("/nonexistent"));
        overlay.set_language(Language::Ko, Language::Ko);
        assert!(overlay.select_tab("Daemon"));
        overlay.on_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));

        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();
        let mut cursor = None;
        let mut terminal = Terminal::new(TestBackend::new(60, 12)).expect("terminal");
        terminal
            .draw(|frame| {
                cursor = draw(frame, frame.area(), &overlay, &theme, symbols);
            })
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let text: String = (0..12)
            .map(|y| (0..60).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            cursor.is_some(),
            "search cursor missing after `/` on daemon tab:\n{text}"
        );
        assert!(
            text.contains(" /") && !text.contains("일치하는 설정이 없습니다"),
            "daemon tab `/` must show search input without bogus no-match text:\n{text}"
        );
    }

    #[test]
    fn daemon_tab_aligns_cjk_labels_by_display_width_preserves_narrow_values_and_localizes_reasons() {
        use crate::settings::{DaemonRow, DaemonSettings};
        use horon_agent_sdk::api::SettingSource;

        let mut overlay = SettingsOverlay::new(std::path::PathBuf::from("/nonexistent"));
        overlay.set_language(Language::Ko, Language::Ko);
        assert!(overlay.select_tab("Daemon"));
        overlay.set_daemon(DaemonSettings::Loaded(vec![
            DaemonRow {
                key: "a".to_string(),
                label: "ASCII label".to_string(),
                value: "VAL1".to_string(),
                source: SettingSource::Default,
                origin: None,
            },
            DaemonRow {
                key: "b".to_string(),
                label: "한국어 설정 이름".to_string(),
                value: "VAL2".to_string(),
                source: SettingSource::Default,
                origin: None,
            },
            DaemonRow {
                key: "c".to_string(),
                label: "Stream idle timeout (seconds)".to_string(),
                value: "\x1b[31m240\x1b[0m".to_string(),
                source: SettingSource::File,
                origin: Some("\x1b[32mconfig.toml\x1b[0m".to_string()),
            },
            DaemonRow {
                key: "d".to_string(),
                label: "Provider".to_string(),
                value: "anthropic-compatible".to_string(),
                source: SettingSource::Default,
                origin: None,
            },
        ]));

        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();

        // At wide 90x16, VAL1 and VAL2 must start at the exact same terminal column.
        let mut wide = Terminal::new(TestBackend::new(90, 16)).expect("wide terminal");
        wide.draw(|frame| {
            let _ = draw(frame, frame.area(), &overlay, &theme, symbols);
        })
        .expect("draw wide");
        let buf = wide.backend().buffer();
        let find_col = |needle: &str| -> u16 {
            for y in 0..16 {
                let mut x = 0u16;
                while x < 90 {
                    let mut got = String::new();
                    let mut cx = x;
                    while cx < 90 && got.len() < needle.len() {
                        let sym = buf[(cx, y)].symbol();
                        got.push_str(sym);
                        cx = cx.saturating_add(u16::try_from(UnicodeWidthStr::width(sym).max(1)).unwrap_or(1));
                    }
                    if got == needle {
                        return x;
                    }
                    x += 1;
                }
            }
            panic!("could not locate `{needle}` in wide daemon tab");
        };
        assert_eq!(
            find_col("VAL1"),
            find_col("VAL2"),
            "CJK daemon label must align its value column by terminal display width"
        );
        let wide_text: String = (0..16)
            .map(|y| (0..90).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            wide_text.contains("config.toml") && !wide_text.contains("[32m"),
            "daemon source origin leaked ANSI escapes:\n{wide_text}"
        );

        // At narrow 34x12, both short/long labels and long values stay readable.
        let mut narrow = Terminal::new(TestBackend::new(34, 12)).expect("narrow terminal");
        narrow
            .draw(|frame| {
                let _ = draw(frame, frame.area(), &overlay, &theme, symbols);
            })
            .expect("draw narrow");
        let narrow_buf = narrow.backend().buffer();
        let narrow_text: String = (0..12)
            .map(|y| (0..34).map(|x| narrow_buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            narrow_text.contains("VAL1")
                && narrow_text.contains("VAL2")
                && narrow_text.contains("240")
                && narrow_text.contains("anthropic-compat"),
            "narrow daemon tab hid values behind label padding:\n{narrow_text}"
        );
        assert!(
            !narrow_text.contains("[31m") && !narrow_text.contains("[0m"),
            "daemon value leaked ANSI escapes:\n{narrow_text}"
        );

        // Even at ultra-narrow 16-col inner width, values stay visible instead of disappearing behind long labels.
        let tiny_rows = daemon_lines(&overlay, &theme, &symbols, 16)
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            tiny_rows.contains("240"),
            "ultra-narrow daemon tab hid value behind untruncated label:\n{tiny_rows}"
        );

        // Standard disconnected / unavailable daemon reasons localize in Korean and wrap on narrow panes.
        overlay.set_daemon(DaemonSettings::Failed("the connection is closed".to_string()));
        assert_eq!(daemon_footer_text(&overlay), "연결이 닫혀 있습니다");
        overlay.set_daemon(DaemonSettings::Unavailable(
            "the daemon does not report daemon settings".to_string(),
        ));
        assert_eq!(daemon_footer_text(&overlay), "이 데몬은 설정 보고를 지원하지 않습니다");
        let mut unavail = Terminal::new(TestBackend::new(26, 12)).expect("unavail terminal");
        unavail
            .draw(|frame| {
                let _ = draw(frame, frame.area(), &overlay, &theme, symbols);
            })
            .expect("draw unavail");
        let unavail_buf = unavail.backend().buffer();
        let unavail_text: String = (0..12)
            .map(|y| (0..26).map(|x| unavail_buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            unavail_text.replace(['\n', ' ', '│'], "").contains("지원하지않습니다"),
            "narrow daemon notice clipped instead of wrapping:\n{unavail_text}"
        );
    }
}

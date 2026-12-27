//! The frame: which rows each part of the screen gets, and drawing it.
//!
//! [`render`] splits the terminal from the top down into the banner, the
//! conversation, the activity panels, the prompt, the attachment band, the
//! queue, the command popup and the input dock, and draws each part into its
//! rows. The dock is a box with the status segments in its top border and the
//! hint in its bottom border; a terminal too small for the box gets the
//! frameless dock, a status row above the draft and a hint row below it.
//! Overlays (a side question, a report, a picker, the settings screen) cover
//! the conversation and leave the input visible.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::App;
use crate::dock::frame::{self as dock_frame, Edge};
use crate::i18n::{ScreenKey, screen};
use crate::pane::transcript_pane;
use crate::theme::Theme;
use crate::{dock, help, i18n, overlays, prompts, statusline};

#[cfg(test)]
mod tests;

/// Rows the conversation keeps when a tall draft asks for more.
const MIN_TRANSCRIPT_ROWS: u16 = 3;

/// Rows the input pane grows to before the draft scrolls inside it.
const MAX_INPUT_ROWS: u16 = 8;

/// What the popup above the dock shows.
#[derive(Clone, Copy)]
enum Popup {
    /// This many rows to choose from.
    List(usize),
    /// A list that came up empty.
    Empty(help::Empty),
}

pub(crate) fn render(frame: &mut ratatui::Frame<'_>, app: &mut App) {
    const MIN_WIDTH: u16 = 20;
    const MIN_HEIGHT: u16 = 6;
    app.input_blocked = frame.area().width < MIN_WIDTH || frame.area().height < MIN_HEIGHT;
    if app.input_blocked {
        let lines = crate::wrap::wrap_line(
            &Line::from(Span::raw(i18n::ui(app.language, i18n::UiKey::TerminalTooSmall))),
            usize::from(frame.area().width).max(1),
        );
        frame.render_widget(Paragraph::new(lines), frame.area());
        return;
    }
    // The popup and the local suggestion are read from the draft on screen,
    // before anything borrows the app to draw.
    app.sync_slash();
    app.sync_suggestions();
    // The turning mark of this frame, read before the overlays are borrowed
    // mutably to draw.
    let spin = app.spin();
    let theme: &Theme = &app.theme;
    let symbols = app.symbols;
    let boxed = dock_frame::is_boxed(frame.area());
    let prompt_rows = dock::prompt_rows(app, frame.area().width, frame.area().height);
    // The popup lists the same commands the hint names, with their
    // descriptions, so the hint is only the fallback for a popup `esc` closed.
    let popup = if app.slash.is_open() {
        Some(Popup::List(app.slash.len()))
    } else {
        app.slash.empty().map(Popup::Empty)
    };
    let hint = if popup.is_some() {
        None
    } else {
        app.live_voice_hint()
            .or_else(|| app.voice_hint())
            .or_else(|| app.completion_hint())
            // The box names the mode on its border, which a frameless dock lacks.
            .or_else(|| app.vim.label().filter(|_| !boxed))
    };
    // The input pane grows with the draft, but never past a cap and never at
    // the transcript's expense: three rows of conversation stay readable on a
    // short terminal, and a taller draft scrolls inside its own pane.
    let metrics = dock_frame::metrics(boxed, frame.area().width, symbols.prompt_marker_width());
    let panel_rows = app.attachments.band_rows(app.input.numbers(), frame.area().width);
    // Messages steered into the running turn wait in the dock beside the
    // follow-ups, labelled apart, until the turn reads them.
    let queue_rows = dock::queue_rows(app.steering_messages().len() + app.queue.len());
    // The box spends two rows on its borders; the frameless dock spends one on
    // the status line and one on the hint when there is one.
    let chrome = if boxed { 2 } else { 1 + u16::from(hint.is_some()) };
    // The popup takes its rows from the transcript, so it is held to what is
    // left once the conversation keeps its minimum: on a terminal too short for
    // both, the conversation wins and the popup shows fewer commands.
    let base_reserved = u16::from(app.banner.is_some())
        .saturating_add(u16::try_from(prompt_rows.len()).unwrap_or(u16::MAX))
        .saturating_add(chrome)
        .saturating_add(panel_rows)
        .saturating_add(queue_rows);
    let fixed = base_reserved.saturating_add(MIN_TRANSCRIPT_ROWS);
    // Never let layout constraints clip the action or its permission scope.
    if let Some(prompts::Prompt::Approval(approval)) = &app.prompt
        && fixed >= frame.area().height
    {
        // The card of a request whose call is unknown names only the tool: hiding
        // the transcript would then hide the command the user is approving.
        if prompt_rows.len() > usize::from(frame.area().height) || app.transcript.approval_target(approval).is_none() {
            app.input_blocked = true;
            let width = usize::from(frame.area().width).max(1);
            let lines: Vec<Line<'static>> = i18n::ui(app.language, i18n::UiKey::ApprovalPausedEnlarge)
                .lines()
                .flat_map(|line| crate::wrap::wrap_line(&Line::from(Span::raw(line)), width))
                .collect();
            frame.render_widget(Paragraph::new(lines), frame.area());
        } else {
            frame.render_widget(Paragraph::new(prompt_rows), frame.area());
        }
        return;
    }
    // A structured question owns every key while open, so on a short pane it
    // takes the frame rather than letting the transcript and dock chop off its
    // options or answer hint.
    if matches!(app.prompt, Some(prompts::Prompt::Ask(_)))
        && app.side.is_none()
        && app.info.is_none()
        && app.picker.is_none()
        && app.overlay.is_none()
        && fixed >= frame.area().height
    {
        frame.render_widget(Paragraph::new(prompt_rows), frame.area());
        return;
    }
    let popup_rows = match popup {
        Some(Popup::List(len)) => {
            (u16::try_from(len.min(help::POPUP_ROWS)).unwrap_or(1)).min(frame.area().height.saturating_sub(fixed))
        }
        Some(Popup::Empty(_)) => 1.min(frame.area().height.saturating_sub(fixed)),
        None => 0,
    };
    let available = frame
        .area()
        .height
        .saturating_sub(fixed.saturating_add(popup_rows).saturating_add(1));
    let subagent_rows = app.subagents.height(available);
    let todo_rows = app.todos.height(available.saturating_sub(subagent_rows));
    let reserved = base_reserved
        .saturating_add(popup_rows)
        .saturating_add(subagent_rows)
        .saturating_add(todo_rows);
    let input_rows = frame
        .area()
        .height
        .saturating_sub(reserved.saturating_add(MIN_TRANSCRIPT_ROWS))
        .clamp(1, MAX_INPUT_ROWS);
    let view = app.input.view(metrics.text_width, input_rows);
    let draft_rows = u16::try_from(view.rows.len()).unwrap_or(1);
    let mut constraints = [Constraint::Length(0); 11];
    let mut len = 0usize;
    for (present, constraint) in [
        (app.banner.is_some(), Constraint::Length(1)),
        (true, Constraint::Min(MIN_TRANSCRIPT_ROWS)),
        (subagent_rows > 0, Constraint::Length(subagent_rows)),
        (todo_rows > 0, Constraint::Length(todo_rows)),
        (!prompt_rows.is_empty(), Constraint::Length(prompt_rows.len() as u16)),
        (panel_rows > 0, Constraint::Length(panel_rows)),
        (queue_rows > 0, Constraint::Length(queue_rows)),
        (!boxed, Constraint::Length(1)),
        (popup_rows > 0, Constraint::Length(popup_rows)),
        (
            true,
            Constraint::Length(if boxed { draft_rows + 2 } else { draft_rows }),
        ),
        (!boxed && hint.is_some(), Constraint::Length(1)),
    ] {
        if present {
            constraints[len] = constraint;
            len += 1;
        }
    }
    let areas = Layout::vertical(&constraints[..len]).split(frame.area());
    let mut index = 0;
    if let Some(banner) = app.banner.as_deref() {
        // A retry in progress is a warning with the turning mark; anything
        // else on the banner is a failure.
        let (color, mark) = if app.reconnecting {
            (theme.core.warning, spin)
        } else {
            (theme.core.error, symbols.warning)
        };
        let style = Style::default().fg(color).add_modifier(Modifier::REVERSED);
        frame.render_widget(
            Paragraph::new(banner_line(banner, mark, app.language)).style(style),
            areas[index],
        );
        index += 1;
    }

    let transcript_area: Rect = areas[index];
    app.viewport_height = Some(transcript_area.height);
    // The rightmost column is the scrollbar's, so the conversation wraps one
    // column narrower and never runs under it.
    let content_width = transcript_area.width.saturating_sub(1).max(1);
    let pane = transcript_pane(app, content_width, transcript_area.height);
    app.pane.top = transcript_area.y;
    // The pane measured through a mutable borrow; the theme is read again below.
    let theme: &Theme = &app.theme;
    let rows_height = transcript_area
        .height
        .saturating_sub(u16::from(pane.indicator.is_some()));
    let rows_area = Rect {
        height: rows_height,
        width: content_width,
        ..transcript_area
    };
    crate::row_paint::draw(frame.buffer_mut(), rows_area, pane.rows.iter());
    dock::draw_scrollbar(frame.buffer_mut(), transcript_area, rows_height, app);
    if let Some(indicator) = pane.indicator {
        let indicator_area = Rect {
            y: transcript_area.y.saturating_add(rows_height),
            height: transcript_area.height.saturating_sub(rows_height),
            ..transcript_area
        };
        frame.render_widget(Paragraph::new(indicator), indicator_area);
    }
    index += 1;

    let paint = crate::look::Paint {
        theme,
        symbols,
        spin,
        lang: app.language,
    };
    if app.subagents.draw_in(frame, areas[index], subagent_rows, paint) {
        index += 1;
    }

    if todo_rows > 0 {
        let lines: Vec<_> = app
            .todos
            .lines_sized(todo_rows, areas[index].width, theme, symbols, spin, app.language)
            .collect();
        frame.render_widget(Paragraph::new(lines), areas[index]);
        index += 1;
    }

    if !prompt_rows.is_empty() {
        frame.render_widget(Paragraph::new(prompt_rows), areas[index]);
        index += 1;
    }

    if panel_rows > 0 {
        frame.render_widget(
            Paragraph::new(app.attachments.band_lines(
                app.input.numbers(),
                areas[index].width,
                symbols,
                theme,
                app.language,
            )),
            areas[index],
        );
        index += 1;
    }

    if queue_rows > 0 {
        let steering = app.steering_messages();
        let look = dock::QueueLook {
            theme,
            symbols: &symbols,
            lang: app.language,
            width: usize::from(areas[index].width),
        };
        let lines = dock::queue_lines_in(&steering, &app.queue, usize::from(queue_rows), &look);
        frame.render_widget(Paragraph::new(lines), areas[index]);
        index += 1;
    }

    // The frameless dock keeps the status on a row of its own, above the popup
    // and the draft.
    if !boxed {
        let status_area = areas[index];
        let line = status_line(app, status_area.width);
        frame.render_widget(
            Paragraph::new(line).style(Style::default().bg(app.theme.status.status_bg)),
            status_area,
        );
        index += 1;
    }

    // Above the input: the commands are read next to the draft they complete.
    if popup_rows > 0 {
        let popup_area = areas[index];
        let width = usize::from(popup_area.width);
        let lines = match popup {
            Some(Popup::List(_)) => {
                let (first, count, overflow) =
                    help::popup_window(app.slash.len(), app.slash.selected(), usize::from(popup_rows));
                let mut lines = help::popup_lines(
                    app.slash.matches(),
                    app.slash.selected(),
                    first,
                    count,
                    width,
                    help::Look {
                        needle: app.slash.needle().unwrap_or(""),
                        symbols,
                    },
                    theme,
                );
                // A list longer than the popup says how much of it is out of view.
                if overflow {
                    lines.push(help::overflow_line_in(
                        app.language,
                        [first, count, app.slash.len(), app.slash.selected()],
                        width,
                        symbols,
                        theme,
                    ));
                }
                lines
            }
            Some(Popup::Empty(kind)) => vec![help::empty_line(kind.text(app.language), width, symbols, theme)],
            None => Vec::new(),
        };
        frame.render_widget(Paragraph::new(lines), popup_area);
        index += 1;
    }

    let dock_area = areas[index];
    let input_area = Rect {
        x: dock_area.x.saturating_add(metrics.inset_x),
        y: dock_area.y.saturating_add(metrics.inset_y),
        width: dock_area.width.saturating_sub(2 * metrics.inset_x),
        height: draft_rows,
    };
    // The mouse click is read against the same cells the frame used, so the
    // pane's position and the character each row starts at are recorded once
    // the layout is final. An edit drops them; the next frame records them
    // again.
    app.input.note_view(
        crate::input::Placement {
            x: input_area.x,
            y: input_area.y,
            lead: metrics.lead,
        },
        &view,
    );
    // One row per visible line of the draft, each attachment chip and skill
    // block where it sits. The ghost suffix was checked against the exact
    // draft before this frame, so what is drawn is a suffix of the text
    // already on screen.
    app.skill_blocks.refresh(&app.input, &app.commands, &view);
    let marker = dock::prompt_marker(symbols.prompt_marker);
    let look = dock::DraftLook {
        marker: &marker,
        lead: metrics.draft_lead,
        text_width: metrics.text_width,
        numbers: app.input.numbers(),
        symbols: &symbols,
        theme,
        ghost: app.ghost_suffix(),
        skills: app.skill_blocks.ranges(),
        skill_mark: symbols.brand,
    };
    let draft = dock::draft_lines(&view, &look, theme);
    if boxed {
        let running = app.pending_turn;
        let edge_color = if running { theme.core.accent } else { theme.core.border };
        let edge = Edge::new(&symbols, Style::default().fg(edge_color));
        let muted = Style::default().fg(theme.core.muted);
        let more = (view.first_line > 0).then(|| {
            let text = screen(app.language, ScreenKey::MoreAbove).replace("{n}", &view.first_line.to_string());
            format!("{} {text}", symbols.more_above)
        });
        let above = match (app.vim.label(), more) {
            (Some(mode), Some(more)) => Some((format!("{mode} {more}"), muted)),
            (mode, more) => mode.or(more).map(|text| (text, muted)),
        };
        let hint_room = usize::from(dock_area.width).saturating_sub(6);
        let hint_spans = match hint {
            Some(text) => vec![Span::styled(text, muted)],
            None => dock_frame::hint_chips(app, running, hint_room),
        };
        let mut lines = Vec::with_capacity(draft.len() + 2);
        lines.push(dock_frame::top_border(dock_area.width, edge, above, |room| {
            status_line(app, room)
        }));
        lines.extend(dock_frame::body_rows(draft, dock_area.width, edge));
        lines.push(dock_frame::bottom_border(dock_area.width, edge, hint_spans));
        frame.render_widget(Paragraph::new(lines), dock_area);
    } else {
        frame.render_widget(Paragraph::new(draft), input_area);
        if let Some(hint) = hint {
            index += 1;
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(hint, Style::default().fg(theme.core.muted)))),
                areas[index],
            );
        }
    }
    if let Some((from, to)) = app.vim.selection(&app.input) {
        let left = input_area.x.saturating_add(metrics.lead);
        for (row, y) in (input_area.y..input_area.bottom()).enumerate() {
            let Some((start, end)) = app.input.covered(&view, row, from, to) else {
                continue;
            };
            for x in left.saturating_add(start)..left.saturating_add(end).min(input_area.right()) {
                frame.buffer_mut()[(x, y)].modifier.insert(Modifier::REVERSED);
            }
        }
    }
    // A side question or a report panel covers the conversation and takes every key.
    if let Some(side) = app.side.as_mut() {
        side.set_spin(spin);
        side.set_language(app.language);
        overlays::side::draw(frame, transcript_area, side, theme, symbols);
        return;
    }
    if let Some(info) = app.info.as_mut() {
        return overlays::info::draw(frame, transcript_area, info, theme, symbols);
    }
    // The settings screen covers the conversation rather than the input, so
    // closing it reveals the transcript unchanged and the message being typed
    // stays visible under it; a picker covers the same area and sits above it.
    if let Some(picker) = app.picker.as_mut() {
        picker.set_spin(spin);
        overlays::picker::draw(frame, transcript_area, picker, theme, symbols);
        return;
    }
    match app.overlay.as_ref() {
        Some(overlay) => {
            if let Some((x, y)) = overlays::settings::draw(frame, transcript_area, overlay, theme, symbols) {
                frame.set_cursor_position((x, y));
            }
        }
        None => {
            let mut cursor_x = input_area
                .x
                .saturating_add(metrics.lead)
                .saturating_add(view.cursor_cell);
            if input_area.width > 0 {
                // The caret never paints past the pane, and the terminal cannot
                // place it at the cell after the last column. In the box the
                // pane ends before the edge, so the caret stays inside it.
                cursor_x = cursor_x.min(input_area.right().saturating_sub(1));
            }
            let cursor_y = input_area
                .y
                .saturating_add(u16::try_from(view.cursor_row).unwrap_or(0))
                .min(input_area.bottom().saturating_sub(1));
            frame.set_cursor_position((cursor_x, cursor_y));
        }
    }
    crate::selection::paint(frame, app);
}

/// The banner's row: the first line of the message after `mark`, and how many
/// lines follow it when there are more.
fn banner_line(message: &str, mark: &str, lang: horon_agent_tool_types::Language) -> Line<'static> {
    let mut lines = message.lines();
    let first = lines.next().unwrap_or("");
    let more = lines.count();
    let mut text = format!("{mark} {first}");
    if more > 0 {
        text.push(' ');
        text.push_str(&screen(lang, ScreenKey::BannerMoreLines).replace("{n}", &more.to_string()));
    }
    Line::from(text)
}

/// The status segments the status-line layout names, joined by the separator
/// in force, drawn into `width` columns.
fn status_line(app: &App, width: u16) -> Line<'static> {
    let layout = &app.statusline;
    let mut data = app.status_data();
    if layout.shows(statusline::SegmentId::Time) {
        data.now = Some(statusline::local_now());
    }
    if layout.shows(statusline::SegmentId::Elapsed) {
        data.elapsed_ms = app.transcript.turn_elapsed_ms();
    }
    let branch = layout
        .shows(statusline::SegmentId::Branch)
        .then(|| statusline::git_branch(app.cwd.as_deref()))
        .flatten();
    data.branch = branch.as_deref();
    let mut symbols = app.symbols;
    symbols.separator = app.status_separator.unwrap_or(symbols.separator);
    statusline::render(&data, layout, &app.theme, symbols, width)
}

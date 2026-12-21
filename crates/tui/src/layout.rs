//! The frame: which rows each part of the screen gets, and drawing it.
//!
//! [`render`] splits the terminal from the top down into the banner, the
//! conversation, the activity panels, the prompt, the attachment band, the
//! queue, the status line, the command popup and the draft, and draws each
//! part into its rows. Overlays (a side question, a report, a picker, the
//! settings screen) cover the conversation and leave the input visible.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{self, App};
use crate::pane::transcript_pane;
use crate::theme::Theme;
use crate::{dock, i18n, overlays, prompts, statusline};

/// Rows the conversation keeps when a tall draft asks for more.
const MIN_TRANSCRIPT_ROWS: u16 = 3;

/// Rows the input pane grows to before the draft scrolls inside it.
const MAX_INPUT_ROWS: u16 = 8;

pub(crate) fn render(frame: &mut ratatui::Frame<'_>, app: &mut App) {
    const MIN_WIDTH: u16 = 20;
    const MIN_HEIGHT: u16 = 6;
    app.input_blocked = frame.area().width < MIN_WIDTH || frame.area().height < MIN_HEIGHT;
    if app.input_blocked {
        frame.render_widget(
            Paragraph::new(i18n::ui(app.language, i18n::UiKey::TerminalTooSmall)),
            frame.area(),
        );
        return;
    }
    // The popup and the local suggestion are read from the draft on screen,
    // before anything borrows the app to draw.
    app.sync_slash();
    app.sync_suggestions();
    let theme: &Theme = &app.theme;
    let symbols = app.symbols;
    let prompt_rows = dock::prompt_rows(app, frame.area().width);
    // The popup lists the same commands the hint names, with their
    // descriptions, so the hint is only the fallback for a popup `esc` closed.
    let popup = app.slash.is_open().then(|| app.slash.len());
    let hint = if popup.is_some() {
        None
    } else {
        app.live_voice_hint()
            .or_else(|| app.voice_hint())
            .or_else(|| app.completion_hint())
    };
    // The input pane grows with the draft, but never past a cap and never at
    // the transcript's expense: three rows of conversation stay readable on a
    // short terminal, and a taller draft scrolls inside its own pane.
    let marker_width = symbols.prompt_marker_width();
    // Every row spends the marker and the gap after it. An attachment chip and
    // a skill block are drawn inside the text, where each sits; the band of
    // attachment cards sits above the status line while the draft holds one.
    let lead_width = marker_width.saturating_add(1);
    let text_width = frame.area().width.saturating_sub(lead_width);
    let panel_rows = app.attachments.band_rows(app.input.numbers(), frame.area().width);
    // Messages steered into the running turn wait in the dock beside the
    // follow-ups, labelled apart, until the turn reads them.
    let steering: Vec<app::Message> = app.steering_messages().into_iter().cloned().collect();
    let queue_rows = dock::queue_rows(steering.len() + app.queue.len());
    // The popup takes its rows from the transcript, so it is held to what is
    // left once the conversation keeps its minimum: on a terminal too short for
    // both, the conversation wins and the popup shows fewer commands.
    let base_reserved = u16::from(app.banner.is_some())
        .saturating_add(u16::try_from(prompt_rows.len()).unwrap_or(u16::MAX))
        .saturating_add(u16::from(hint.is_some()))
        .saturating_add(panel_rows)
        .saturating_add(queue_rows)
        .saturating_add(1);
    let fixed = base_reserved.saturating_add(MIN_TRANSCRIPT_ROWS);
    // Never let layout constraints clip the action or its permission scope.
    if let Some(prompts::Prompt::Approval(approval)) = &app.prompt
        && fixed >= frame.area().height
    {
        // A pending event names only the tool. Without a matching argument line,
        // hiding the transcript would hide the command the user is approving.
        if prompt_rows.len() > usize::from(frame.area().height)
            || app
                .transcript
                .argument_summary_for_request(&approval.request_id)
                .is_none()
        {
            app.input_blocked = true;
            frame.render_widget(
                Paragraph::new(i18n::ui(app.language, i18n::UiKey::ApprovalPausedEnlarge)),
                frame.area(),
            );
        } else {
            frame.render_widget(Paragraph::new(prompt_rows), frame.area());
        }
        return;
    }
    let popup_rows = match popup {
        Some(len) => (u16::try_from(len.min(crate::help::POPUP_ROWS)).unwrap_or(1))
            .min(frame.area().height.saturating_sub(fixed)),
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
    let view = app.input.view(text_width, input_rows);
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
        (true, Constraint::Length(1)),
        (popup_rows > 0, Constraint::Length(popup_rows)),
        (true, Constraint::Length(u16::try_from(view.rows.len()).unwrap_or(1))),
        (hint.is_some(), Constraint::Length(1)),
    ] {
        if present {
            constraints[len] = constraint;
            len += 1;
        }
    }
    let areas = Layout::vertical(&constraints[..len]).split(frame.area());
    let mut index = 0;
    if let Some(banner) = app.banner.as_deref() {
        let style = Style::default().fg(theme.core.error).add_modifier(Modifier::REVERSED);
        frame.render_widget(
            Paragraph::new(Line::from(vec![Span::raw("! "), Span::raw(banner)])).style(style),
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
    frame.render_widget(Paragraph::new(pane.rows), rows_area);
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

    if app.subagents.draw_in(
        frame,
        areas[index],
        subagent_rows,
        theme,
        symbols,
        app.spin(),
        app.language,
    ) {
        index += 1;
    }

    if todo_rows > 0 {
        let lines: Vec<_> = app
            .todos
            .lines_in(todo_rows, theme, symbols, app.spin(), app.language)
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
            Paragraph::new(app.attachments.band_lines(app.input.numbers(), areas[index].width)),
            areas[index],
        );
        index += 1;
    }

    if queue_rows > 0 {
        let steering: Vec<&app::Message> = steering.iter().collect();
        let lines = dock::queue_lines_in(&steering, &app.queue, usize::from(queue_rows), theme, app.language);
        frame.render_widget(Paragraph::new(lines), areas[index]);
        index += 1;
    }

    let status_area = areas[index];
    frame.render_widget(status_widget(app, status_area.width), status_area);
    index += 1;

    // Above the input and below the status line: the commands are read next to
    // the draft they complete, and the decision line keeps its own row.
    if popup_rows > 0 {
        let popup_area = areas[index];
        let (first, count, overflow) =
            crate::help::popup_window(app.slash.len(), app.slash.selected(), usize::from(popup_rows));
        let mut lines = crate::help::popup_lines(
            app.slash.matches(),
            app.slash.selected(),
            first,
            count,
            usize::from(popup_area.width),
            crate::help::Look {
                needle: app.slash.needle().unwrap_or(""),
                symbols,
            },
            theme,
        );
        // A list longer than the popup says how much of it is out of view.
        if overflow {
            lines.push(crate::help::overflow_line(
                first,
                count,
                app.slash.len(),
                app.slash.selected(),
                usize::from(popup_area.width),
                symbols,
                theme,
            ));
        }
        frame.render_widget(Paragraph::new(lines), popup_area);
        index += 1;
    }

    let input_area = areas[index];
    // The mouse click is read against the same cells the frame used, so the
    // pane's position and the character each row starts at are recorded once
    // the layout is final. An edit drops them; the next frame records them
    // again.
    app.input.note_view(
        crate::input::Placement {
            x: input_area.x,
            y: input_area.y,
            lead: lead_width,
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
        lead: lead_width,
        text_width,
        numbers: app.input.numbers(),
        ghost: app.ghost_suffix(),
        skills: app.skill_blocks.ranges(),
    };
    frame.render_widget(Paragraph::new(dock::draft_lines(&view, &look, theme)), input_area);
    if let Some(hint) = hint {
        index += 1;
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(hint, Style::default().fg(theme.core.muted)))),
            areas[index],
        );
    }
    // A side question or a report panel covers the conversation and takes every key.
    if let Some(side) = app.side.as_mut() {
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
            let mut cursor_x = input_area.x.saturating_add(lead_width).saturating_add(view.cursor_cell);
            if input_area.width > 0 {
                // The caret never paints past the pane, and the terminal cannot
                // place it at the cell after the last column.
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

/// The bottom line: the segments the status-line layout names, joined by the
/// separator in force, on the theme's background unless `statusline.background`
/// leaves the terminal's own showing.
fn status_widget(app: &App, width: u16) -> Paragraph<'static> {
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
    let line = statusline::render(&data, layout, &app.theme, symbols, width);
    Paragraph::new(line).style(Style::default().bg(app.theme.status.status_bg))
}

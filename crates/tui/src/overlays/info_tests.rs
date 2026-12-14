use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Modifier;

use crate::app::App;

const REPORT: &str =
    "ID: session_a\nTitle: demo\nFile: /home/u/.horon/sessions/session_a/events.jsonl\n\nProvider\nName: magpie";

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

/// An app showing `REPORT` as the `/session` panel, drawn once so the panel
/// knows where its rows sit, with the wheel capture on as it ships.
fn panel() -> (App, Terminal<TestBackend>) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut app = App::new("socket · session_a".to_string(), receiver);
    app.mouse_scroll = true;
    sender
        .send(crate::sdk_bridge::Incoming::SessionInfo(REPORT.to_string()))
        .expect("send the report");
    crate::loop_io::drain_events(&mut app);
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
    crate::draw(&mut terminal, &mut app).expect("draw");
    (app, terminal)
}

/// The screen cell `needle` starts on.
fn find(terminal: &Terminal<TestBackend>, needle: &str) -> (u16, u16) {
    let buffer = terminal.backend().buffer();
    for y in 0..buffer.area.height {
        let row: String = (0..buffer.area.width).map(|x| buffer[(x, y)].symbol()).collect();
        if let Some(byte) = row.find(needle) {
            let column = u16::try_from(row[..byte].chars().count()).expect("column");
            return (column, y);
        }
    }
    panic!("{needle} is not on screen:\n{}", terminal.backend());
}

/// Press at `from`, drag to `to`, and let go, as a pointer does.
fn drag(app: &mut App, from: (u16, u16), to: (u16, u16)) {
    app.on_mouse(mouse(MouseEventKind::Down(MouseButton::Left), from.0, from.1));
    app.on_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), to.0, to.1));
    app.on_mouse(mouse(MouseEventKind::Up(MouseButton::Left), to.0, to.1));
}

#[test]
fn a_drag_over_the_session_panel_marks_and_copies_the_text_under_it() {
    let (mut app, mut terminal) = panel();
    let (x, y) = find(&terminal, "ID: session_a");
    // `session_a` sits after the four columns of `ID: `.
    drag(&mut app, (x + 4, y), (x + 12, y));
    crate::draw(&mut terminal, &mut app).expect("draw");
    let buffer = terminal.backend().buffer();
    assert!(
        buffer[(x + 4, y)].modifier.contains(Modifier::REVERSED),
        "{}",
        terminal.backend()
    );
    assert!(buffer[(x + 12, y)].modifier.contains(Modifier::REVERSED));
    assert!(!buffer[(x + 3, y)].modifier.contains(Modifier::REVERSED));

    app.on_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL));
    let copy = app.take_copy().expect("ctrl+c copies the marked range");
    assert_eq!(copy.text, "session_a");
    assert_eq!(copy.label, "the selection");
    assert!(app.info.is_some(), "copying leaves the panel open");
}

#[test]
fn a_drag_across_rows_copies_each_row_it_covers() {
    let (mut app, terminal) = panel();
    let (x, y) = find(&terminal, "ID: session_a");
    let (_, title_row) = find(&terminal, "Title: demo");
    drag(&mut app, (x, y), (x + 10, title_row));
    app.on_key(key(KeyCode::Char('c'), KeyModifiers::SUPER));
    assert_eq!(
        app.take_copy().expect("cmd+c copies").text,
        "ID: session_a\nTitle: demo"
    );
}

#[test]
fn c_copies_the_whole_session_report() {
    let (mut app, _terminal) = panel();
    app.on_key(key(KeyCode::Char('c'), KeyModifiers::NONE));
    let copy = app.take_copy().expect("c copies the report");
    assert_eq!(copy.text, REPORT);
    assert_eq!(copy.label, "the session report");
}

#[test]
fn a_press_outside_the_report_or_a_plain_click_selects_nothing() {
    let (mut app, terminal) = panel();
    let (x, y) = find(&terminal, "ID: session_a");
    // The border column left of the text is not part of the report.
    drag(&mut app, (x - 2, y), (x + 6, y));
    app.on_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(app.take_copy().is_none(), "a drag that began on the border copied text");
    // A click that never moved marks one cell, which is no selection.
    drag(&mut app, (x + 4, y), (x + 4, y));
    app.on_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(app.take_copy().is_none(), "a plain click copied text");
    assert!(app.info.is_some(), "ctrl+c with nothing marked closed the panel");
}

#[test]
fn the_footer_reports_the_copy_while_the_panel_hides_the_conversation() {
    let (mut app, mut terminal) = panel();
    app.on_key(key(KeyCode::Char('c'), KeyModifiers::NONE));
    let mut written = Vec::new();
    let env = |name: &str| (name == "TERM_PROGRAM").then(|| "iTerm.app".to_string());
    assert!(crate::loop_io::flush_copy(&mut app, &mut written, env));
    assert!(!written.is_empty(), "the copy sequence was not written");
    crate::draw(&mut terminal, &mut app).expect("draw");
    let screen = format!("{}", terminal.backend());
    assert!(
        screen.contains("asked the terminal to copy the session report"),
        "{screen}"
    );

    // The next key returns the footer to the key list.
    app.on_key(key(KeyCode::Down, KeyModifiers::NONE));
    crate::draw(&mut terminal, &mut app).expect("draw");
    let screen = format!("{}", terminal.backend());
    assert!(screen.contains("c copy all"), "{screen}");
}

#[test]
fn opening_the_panel_drops_a_range_marked_in_the_conversation() {
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut app = App::new("socket · session_a".to_string(), receiver);
    app.selection = Some(crate::selection::Selection::start(crate::selection::Point {
        column: 0,
        distance: 0,
    }));
    sender
        .send(crate::sdk_bridge::Incoming::SessionInfo(REPORT.to_string()))
        .expect("send the report");
    crate::loop_io::drain_events(&mut app);
    assert!(app.selection.is_none());
}

#[test]
fn a_drag_in_a_scrolled_report_copies_the_rows_on_screen_and_keeps_the_position_visible() {
    let report = (1..=60)
        .map(|n| format!("Row {n:02}: value {n:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut app = App::new("socket · session_a".to_string(), receiver);
    app.mouse_scroll = true;
    sender
        .send(crate::sdk_bridge::Incoming::SessionInfo(report))
        .expect("send the report");
    crate::loop_io::drain_events(&mut app);
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
    crate::draw(&mut terminal, &mut app).expect("draw");
    for _ in 0..10 {
        app.on_key(key(KeyCode::Down, KeyModifiers::NONE));
    }
    crate::draw(&mut terminal, &mut app).expect("draw");
    let screen = format!("{}", terminal.backend());
    assert!(!screen.contains("Row 10:"), "the report did not scroll:\n{screen}");
    assert!(
        screen.contains(" of 60 ·"),
        "the scroll position was cut from the footer:\n{screen}"
    );
    let (x, y) = find(&terminal, "Row 11: value 11");
    let (_, next) = find(&terminal, "Row 12: value 12");
    drag(&mut app, (x, y), (x + 15, next));
    app.on_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(
        app.take_copy().expect("ctrl+c copies").text,
        "Row 11: value 11\nRow 12: value 12"
    );
}

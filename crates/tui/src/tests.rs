//! Rendering and key-handling tests for the whole client.
//!
//! These drive `draw` against a `TestBackend` and the app's key handling, so they
//! need the crate root's private helpers. They live in their own file because
//! `lib.rs` is at its code-size budget and production code keeps the room;
//! `streaming_tests.rs` is the same arrangement for streamed text.

use super::*;
use crate::app::Action;
use horon_agent_sdk::api::ApiEvent;
use ratatui::backend::TestBackend;

fn app_with(socket: Option<std::path::PathBuf>) -> App {
    let (_sender, receiver) = std::sync::mpsc::channel();
    match socket {
        Some(path) => App::new(path.display().to_string(), receiver),
        None => App::new("default socket".to_string(), receiver),
    }
}

fn draw_to_string(app: &mut App) -> String {
    let backend = TestBackend::new(80, 24);
    let mut terminal = match Terminal::new(backend) {
        Ok(terminal) => terminal,
        Err(error) => panic!("test backend failed: {error}"),
    };
    if let Err(message) = draw(&mut terminal, app) {
        panic!("draw failed: {message}");
    }
    format!("{}", terminal.backend())
}

fn text_event(text: &str) -> ApiEvent {
    ApiEvent::TextDelta {
        session_id: "s1".into(),
        text: text.into(),
        message_id: Some("m1".into()),
    }
}

#[test]
fn streams_text_and_finishes_turn() {
    let mut app = app_with(None);
    app.apply_event(&text_event("Hello"));
    app.apply_event(&text_event(", "));
    app.apply_event(&text_event("world"));
    app.apply_event(&ApiEvent::ToolStart {
        session_id: "s1".into(),
        call_id: "c1".into(),
        name: "bash".into(),
    });
    app.apply_event(&ApiEvent::ToolDone {
        session_id: "s1".into(),
        call_id: "c1".into(),
        name: "bash".into(),
        output: "ok".into(),
        error: None,
        verdict: None,
    });
    app.apply_event(&ApiEvent::TurnDone {
        session_id: "s1".into(),
        pending_soft_interrupts: None,
        message_pending: false,
    });

    let screen = draw_to_string(&mut app);
    assert!(
        screen.contains("Hello, world"),
        "assistant text missing from:\n{screen}"
    );
    // The card's title carries the outcome's glyph from the theme's preset.
    assert!(
        screen.contains(&format!("{} bash", app.symbols.tool_done)),
        "tool card missing from:\n{screen}"
    );
    assert!(screen.contains("╰─"), "the card did not close:\n{screen}");
    assert!(!app.pending_turn);
}

#[test]
fn approval_pending_shows_prompt_and_resolves() {
    let mut app = app_with(None);
    app.apply_event(&ApiEvent::ApprovalPending {
        session_id: "s1".into(),
        request_id: "r1".into(),
        action: "bash: rm -rf build".into(),
        expires_at: None,
        tool_call_id: None,
        summary: None,
        message_pending: false,
    });
    let screen = draw_to_string(&mut app);
    assert!(screen.contains("approval needed"), "prompt not drawn:\n{screen}");
    assert!(screen.contains("rm -rf build"), "action missing:\n{screen}");

    let action = app.on_key(key(crossterm::event::KeyCode::Char('y')));
    assert!(
        matches!(action, Some(Action::Approval { approved: true, .. })),
        "y did not answer the prompt: {action:?}"
    );

    app.apply_event(&ApiEvent::ApprovalResolved {
        session_id: "s1".into(),
        request_id: "r1".into(),
        approved: true,
        via: "inline".into(),
        resolved_by: "tool".into(),
    });
    let screen = draw_to_string(&mut app);
    assert!(!screen.contains("approval needed"), "prompt still drawn:\n{screen}");
    // The answer itself stays in the transcript: the line says what was allowed
    // and that the call still has to be retried.
    assert!(
        screen.contains("you allowed bash"),
        "the answer left no line:\n{screen}"
    );
}

#[test]
fn submit_sends_and_quit_leaves() {
    let mut app = app_with(None);
    for character in "hi".chars() {
        app.on_key(key(crossterm::event::KeyCode::Char(character)));
    }
    assert_eq!(
        app.on_key(key(crossterm::event::KeyCode::Enter)),
        Some(Action::Send("hi".into()))
    );
    assert!(app.pending_turn);
    assert_eq!(app.transcript.items().last(), Some(&Item::User("hi".into())));
    assert!(app.input.text().is_empty());

    for character in "/quit".chars() {
        app.on_key(key(crossterm::event::KeyCode::Char(character)));
    }
    assert_eq!(app.on_key(key(crossterm::event::KeyCode::Enter)), Some(Action::Quit));
}

/// `esc` on the "no matching commands" row closes the row; the running turn
/// behind it is not interrupted.
#[test]
fn esc_on_an_empty_command_list_closes_it_without_stopping_the_turn() {
    let mut app = app_with(None);
    app.pending_turn = true;
    for character in "/zzzz".chars() {
        app.on_key(key(crossterm::event::KeyCode::Char(character)));
    }
    let screen = draw_to_string(&mut app);
    assert!(screen.contains("no matching commands"), "{screen}");
    assert_eq!(app.on_key(key(crossterm::event::KeyCode::Esc)), None);
    assert!(app.pending_turn);
    let screen = draw_to_string(&mut app);
    assert!(!screen.contains("no matching commands"), "{screen}");
    assert_eq!(app.input.text(), "/zzzz");
}

#[test]
fn ctrl_c_cancels_a_turn_and_ctrl_d_leaves_once_it_stops() {
    let mut app = app_with(None);
    app.pending_turn = true;
    let cancel = crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('c'),
        crossterm::event::KeyModifiers::CONTROL,
    );
    assert_eq!(app.on_key(cancel), Some(Action::Cancel));

    let quit = crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('d'),
        crossterm::event::KeyModifiers::CONTROL,
    );
    // The cancel is a request: the harness has not stopped the turn yet, so
    // `ctrl+d` must not drop the session from under it.
    assert_eq!(app.on_key(quit), None);
    assert!(app.pending_turn);

    app.apply_event(&ApiEvent::TurnStopped {
        session_id: "s1".into(),
        reason: horon_agent_sdk::api::TurnStopReason::Interrupted,
        message: "the turn was interrupted".into(),
        provider_stop_reason: None,
    });
    assert_eq!(app.on_key(quit), Some(Action::Quit));
}

fn key(code: crossterm::event::KeyCode) -> crossterm::event::KeyEvent {
    crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE)
}

/// Copying a range of the conversation keeps what the cards say and drops the
/// rails that mark them: a user message and a code block paste as text.
#[test]
fn copied_conversation_text_leaves_the_rails_behind() {
    use crate::selection::{Point, Selection};
    let mut app = app_with(None);
    app.transcript.push_user("copy this line");
    app.transcript
        .push_assistant("```rust\nfn main() {\n    println!(\"hi\");\n}\n```".to_string());
    let screen = draw_to_string(&mut app);
    assert!(screen.contains(app.symbols.rail), "{screen}");
    let mut selection = Selection::start(Point {
        column: 0,
        distance: 12,
    });
    selection.extend(
        Point {
            column: 200,
            distance: 0,
        },
        None,
    );
    selection.finish();
    app.selection = Some(selection);
    assert!(app.copy_mouse_selection());
    let copied = app.take_copy().expect("a copy request").text;
    assert!(copied.contains("copy this line"), "{copied:?}");
    assert!(copied.contains("    println!(\"hi\");"), "{copied:?}");
    for rail in [app.symbols.rail, app.symbols.rail_thin] {
        assert!(!copied.contains(rail), "{rail:?} in {copied:?}");
    }
    assert!(copied.lines().any(|line| line == "copy this line"), "{copied:?}");
}

/// In the ascii preset the rail and a table's border are both `|`: copying
/// still drops the rail of a message and of a code block whose line ends in a
/// pipe, and keeps the left border of a table.
#[test]
fn copied_ascii_text_keeps_a_tables_left_border() {
    use crate::selection::{Point, Selection};
    let mut app = app_with(None);
    app.symbols = crate::theme::SymbolPreset::Ascii.symbols();
    app.transcript.push_user("copy this line");
    app.transcript.push_assistant(
        "| name | value |\n| --- | --- |\n| alpha | 1 |\n\n```sh\nhead -n 5 |\n  grep x\n```".to_string(),
    );
    draw_to_string(&mut app);
    let mut selection = Selection::start(Point {
        column: 0,
        distance: 40,
    });
    selection.extend(
        Point {
            column: 200,
            distance: 0,
        },
        None,
    );
    selection.finish();
    app.selection = Some(selection);
    assert!(app.copy_mouse_selection());
    let copied = app.take_copy().expect("a copy request").text;
    assert!(copied.lines().any(|line| line == "copy this line"), "{copied:?}");
    let row = copied
        .lines()
        .find(|line| line.contains("alpha"))
        .unwrap_or_else(|| panic!("no table row in {copied:?}"));
    assert!(row.trim_start().starts_with('|'), "{row:?} in {copied:?}");
    assert!(copied.lines().any(|line| line == "head -n 5 |"), "{copied:?}");
}

/// Selecting an earlier turn while un-scrolled copies that exact row, and
/// wide Korean or macOS NFD Hangul boundaries keep full clusters intact.
#[test]
fn mouse_selection_copies_earlier_turns_and_preserves_korean_wide_and_nfd_clusters() {
    use crate::selection::Selection;
    let mut app = app_with(None);
    app.transcript.push_user("first");
    app.transcript.push_assistant(
        "FIRST_ROW_ALPHA\n가나다라마바\n\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}.txt".to_string(),
    );
    app.transcript.push_user("second");
    app.transcript.push_assistant("LAST_ROW_OMEGA".to_string());
    let screen = draw_to_string(&mut app);
    let rows: Vec<&str> = screen.lines().collect();
    let find_row = |needle: &str| {
        rows.iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle:?} in:\n{screen}")) as u16
    };

    // 1. Earlier turn row (distance > 0 while un-scrolled) must not shift down.
    let first_y = find_row("FIRST_ROW_ALPHA");
    let (start, _) = app.pane.locate(0, first_y);
    let (end, _) = app.pane.locate(14, first_y);
    let mut sel = Selection::start(start);
    sel.extend(end, None);
    sel.finish();
    app.selection = Some(sel);
    assert!(app.copy_mouse_selection());
    assert_eq!(app.take_copy().expect("copy").text, "FIRST_ROW_ALPHA");

    // 2. Starting on the right half of wide Korean '가' (col 1..=5) keeps '가나다'.
    let ko_y = find_row("가나다라마바");
    let (start, _) = app.pane.locate(1, ko_y);
    let (end, _) = app.pane.locate(5, ko_y);
    let mut sel = Selection::start(start);
    sel.extend(end, None);
    sel.finish();
    app.selection = Some(sel);
    assert!(app.copy_mouse_selection());
    assert_eq!(app.take_copy().expect("copy").text, "가나다");

    // 3. NFD Hangul: cols 0..=1 keep full '한' (ᄒ+ᅡ+ᆫ); cols 2..=3 keep full '글' (ᄀ+ᅳ+ᆯ) with no orphan Jamo.
    let nfd_y = find_row(".txt");
    let (start, _) = app.pane.locate(0, nfd_y);
    let (end, _) = app.pane.locate(1, nfd_y);
    let mut sel = Selection::start(start);
    sel.extend(end, None);
    sel.finish();
    app.selection = Some(sel);
    assert!(app.copy_mouse_selection());
    assert_eq!(app.take_copy().expect("copy").text, "\u{1112}\u{1161}\u{11AB}");

    let (start, _) = app.pane.locate(2, nfd_y);
    let (end, _) = app.pane.locate(3, nfd_y);
    let mut sel = Selection::start(start);
    sel.extend(end, None);
    sel.finish();
    app.selection = Some(sel);
    assert!(app.copy_mouse_selection());
    assert_eq!(app.take_copy().expect("copy").text, "\u{1100}\u{1173}\u{11AF}");
}

/// A writer that keeps what it was given where the test can read it.
#[derive(Clone, Default)]
struct Tap(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

impl std::io::Write for Tap {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_frame_drawn_on_a_terminal_is_one_synchronized_update_of_the_same_screen() {
    use ratatui::layout::Rect;
    use ratatui::{TerminalOptions, Viewport};

    let mut app = app_with(None);
    app.apply_event(&text_event("Hello world"));
    let tap = Tap::default();
    let mut terminal = Terminal::with_options(
        ratatui::backend::CrosstermBackend::new(tap.clone()),
        TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 0, 60, 12)),
        },
    )
    .expect("terminal over a buffer");
    draw_synchronized(&mut terminal, &mut app).expect("draw");
    let bytes = tap.0.borrow().clone();
    assert!(bytes.starts_with(b"\x1b[?2026h"), "{}", bytes.escape_ascii());
    assert!(bytes.ends_with(b"\x1b[?2026l"), "{}", bytes.escape_ascii());
    let drawn = String::from_utf8_lossy(&bytes);
    assert!(drawn.contains("Hello world"), "{drawn:?}");
    assert_eq!(drawn.matches("\x1b[?2026h").count(), 1);
    assert_eq!(drawn.matches("\x1b[?2026l").count(), 1);
}

#[test]
fn model_preset_flag_applies_the_preset_before_the_goal_starts() {
    let args = Args::parse(
        [
            "--goal",
            "ship",
            "--goal-budget",
            "100",
            "--model=m",
            "--model-preset=focus",
        ]
        .map(String::from),
    )
    .expect("arguments");
    let commands = args.startup_commands();
    assert_eq!(
        commands.first(),
        Some(&crate::sdk_bridge::Command::Runtime {
            command: horon_agent_sdk::RuntimeCommand::ModelPreset,
            arguments: vec!["apply".into(), "focus".into()],
        })
    );
    assert_eq!(commands.get(1), Some(&crate::sdk_bridge::Command::Model("m".into())));
    assert_eq!(commands.len(), 3);
}

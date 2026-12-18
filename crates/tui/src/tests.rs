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

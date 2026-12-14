use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::app::App;

/// An app on `session_id` whose pane shows one exchange.
fn talked(session_id: &str) -> App {
    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = App::new(format!("socket · {session_id}"), receiver);
    app.session_id = Some(session_id.to_string());
    app.transcript.push_user("hi");
    app.transcript.push_assistant("hello");
    app
}

fn submit(app: &mut App, line: &str) {
    app.input.set_text(line);
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
}

#[test]
fn a_session_with_a_conversation_names_the_resume_command() {
    assert_eq!(
        talked("session_a").resume_lines(false).as_deref(),
        Some("Resume this session with\nhoron --resume session_a\n")
    );
}

#[test]
fn the_lines_are_dimmed_unless_colour_is_off() {
    assert_eq!(
        talked("session_a").resume_lines(true).as_deref(),
        Some("\x1b[2mResume this session with\x1b[0m\n\x1b[2mhoron --resume session_a\x1b[0m\n")
    );
    assert!(color_allowed(None));
    assert!(color_allowed(Some(std::ffi::OsStr::new(""))));
    assert!(!color_allowed(Some(std::ffi::OsStr::new("1"))));
}

#[test]
fn the_header_follows_the_client_language() {
    let mut app = talked("session_a");
    app.language = Language::Ko;
    assert_eq!(
        app.resume_lines(false).as_deref(),
        Some("이 세션을 다시 열려면\nhoron --resume session_a\n")
    );
}

#[test]
fn nothing_is_printed_for_a_session_that_holds_no_message() {
    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = App::new("socket · session_a".to_string(), receiver);
    assert_eq!(app.resume_lines(false), None, "no session");
    app.session_id = Some("session_a".to_string());
    assert_eq!(app.resume_lines(false), None, "an empty pane");
    app.transcript.push_notice("profile: work".to_string());
    assert_eq!(app.resume_lines(false), None, "notices alone are not stored");
}

#[test]
fn clearing_the_pane_keeps_the_command_for_the_same_session_only() {
    let mut app = talked("session_a");
    submit(&mut app, "/clear");
    assert!(
        !holds_conversation(app.transcript.items()),
        "/clear left the exchange on screen"
    );
    assert_eq!(
        app.resume_lines(false).as_deref(),
        Some("Resume this session with\nhoron --resume session_a\n")
    );
    // Another session on screen with nothing in it owes no command.
    app.session_id = Some("session_b".to_string());
    assert_eq!(app.resume_lines(false), None);
}

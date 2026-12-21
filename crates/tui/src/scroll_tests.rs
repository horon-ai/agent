//! Scrollback: the offset arithmetic, and the rows a held view draws.
//!
//! The unit tests drive [`Scroll`] with made-up row heights, so the clamping and
//! growth rules are checked without a terminal. The rest draw into a
//! `TestBackend` and read the screen, because "the rows did not move" is a
//! statement about what was drawn.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;

use super::*;
use crate::app::Action;
use crate::prompts::Prompt;
fn app() -> App {
    let (_sender, receiver) = std::sync::mpsc::channel();
    App::new("test socket".to_string(), receiver)
}

fn draw_at(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = match Terminal::new(backend) {
        Ok(terminal) => terminal,
        Err(error) => panic!("test backend failed: {error}"),
    };
    if let Err(message) = draw(&mut terminal, app) {
        panic!("draw failed: {message}");
    }
    format!("{}", terminal.backend())
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn unreadable_approval_waits_for_a_visible_choice() {
    let mut app = app();
    app.prompt = Some(Prompt::approval(
        "r1".into(),
        "bash: echo retry > tui-smoke.txt && echo tui-smoke-done".into(),
    ));
    let screen = draw_at(&mut app, 20, 6);
    assert!(screen.contains("Enlarge terminal"), "{screen}");
    for ch in ['y', 'a'] {
        assert_eq!(app.on_key(key(KeyCode::Char(ch))), None);
    }
    let screen = draw_at(&mut app, 100, 28);
    assert!(
        screen.contains("tui-smoke.txt") && screen.contains("esc deny"),
        "{screen}"
    );
    assert!(matches!(
        app.on_key(key(KeyCode::Char('y'))),
        Some(Action::Approval {
            approved: true,
            always: false,
            ..
        })
    ));
}

/// A list whose rows failed to load stays open and shows why, rather than
/// closing onto a warning the overlay was covering.
#[test]
fn a_list_that_failed_to_load_shows_the_failure_in_place() {
    use crate::overlays::picker::{Kind, Picker};
    let mut app = app();
    app.picker = Some(Picker::loading(Kind::Sessions, "Sessions", "no sessions"));
    app.request_failed("list sessions: the daemon refused");
    assert!(app.picker.as_ref().is_some_and(|picker| !picker.is_loading()));
    let screen = draw_at(&mut app, 80, 24);
    assert!(screen.contains("the daemon refused"), "{screen}");
}

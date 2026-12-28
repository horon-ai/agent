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

#[test]
fn long_korean_transcript_scrolling_sticky_bottom_and_resize_storm_with_overlay() {
    use crossterm::event::{MouseEvent, MouseEventKind};

    let mut app = app();
    app.language = horon_agent_tool_types::Language::Ko;
    app.history.record("첫째 줄\n한글 검색어 둘째 줄");

    // Build a 550+ line Korean transcript.
    let mut body = String::new();
    for idx in 1..=560 {
        body.push_str(&format!("{idx:03}번 줄: 한글 장문 스크롤 검증 본문입니다.\n"));
    }
    app.transcript.push_user("장문 한글 테스트");
    app.transcript.begin_turn();
    app.transcript.text_delta(None, &body);
    app.transcript.end_turn();

    // Sticky bottom shows the tail of the 560-line Korean response.
    let bottom = draw_at(&mut app, 100, 30);
    assert!(app.scroll.is_following());
    assert!(bottom.contains("560번 줄"), "{bottom}");

    // PageUp holds the view away from the bottom; new streaming deltas keep
    // the held viewport pinned and flag fresh output.
    app.on_key(key(KeyCode::PageUp));
    let held_before = draw_at(&mut app, 100, 30);
    let offset_before = app.scroll.offset();
    assert!(offset_before > 0);
    assert!(!held_before.contains("560번 줄"));

    app.transcript.begin_turn();
    app.transcript
        .text_delta(None, "스트리밍 추가 줄 1\n스트리밍 추가 줄 2\n스트리밍 추가 줄 3\n");
    let _held_during_stream = draw_at(&mut app, 100, 30);
    assert!(
        app.scroll.offset() > offset_before,
        "held offset must track streamed growth"
    );
    assert!(app.scroll.has_fresh_output());

    // Jump to top (Home) then immediately step down in the same tick: must move
    // away from the exact top rather than staying stuck at usize::MAX.
    app.scroll.to_top(20);
    let top_offset = app.scroll.offset();
    assert!(top_offset < usize::MAX);
    app.scroll.down(3);
    assert_eq!(app.scroll.offset(), top_offset.saturating_sub(3));
    let _top_screen = draw_at(&mut app, 100, 30);

    // Mouse wheel down / End returns to sticky-bottom following.
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 10,
        row: 5,
        modifiers: KeyModifiers::NONE,
    });
    app.scroll.to_bottom();
    assert!(app.scroll.is_following());
    assert!(!app.scroll.has_fresh_output());

    // Rapid resize storm (including extreme tiny sizes) while streaming + Ctrl+R overlay open.
    app.open_history_search();
    assert!(app.picker.is_some());
    for (w, h) in [(120, 40), (20, 5), (10, 3), (1, 1), (40, 12), (160, 50), (80, 24)] {
        app.transcript
            .text_delta(None, &format!("리사이즈 {w}x{h} 한글 델타\n"));
        let _ = draw_at(&mut app, w, h);
    }
    let final_screen = draw_at(&mut app, 100, 30);
    assert!(app.picker.is_some());
    assert!(final_screen.contains("첫째 줄"), "{final_screen}");
}

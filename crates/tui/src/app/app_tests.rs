//! Terminal app behavior under harness events.

use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn app() -> App {
    let (_sender, receiver) = mpsc::channel();
    App::new("socket · session".to_string(), receiver)
}

#[test]
fn approval_resolves_only_for_its_own_request() {
    let mut app = app();
    app.apply_event(&ApiEvent::ApprovalPending {
        session_id: "s1".into(),
        request_id: "r1".into(),
        action: "bash".into(),
        expires_at: None,
        tool_call_id: None,
        summary: None,
    });
    app.apply_event(&ApiEvent::ApprovalResolved {
        session_id: "s1".into(),
        request_id: "other".into(),
        approved: true,
        via: "file".into(),
        resolved_by: "tool".into(),
    });
    assert!(app.prompt.is_some(), "an unrelated resolution closed the prompt");
    app.apply_event(&ApiEvent::ApprovalResolved {
        session_id: "s1".into(),
        request_id: "r1".into(),
        approved: false,
        via: "inline".into(),
        resolved_by: "tool".into(),
    });
    assert!(app.prompt.is_none());
}

/// A call still running when its turn stops: only the reader's own interrupt
/// reads as cancelled; a provider failure ends it with the neutral sentence.
#[test]
fn only_an_interrupted_turn_cancels_its_running_calls() {
    for (reason, expected) in [
        (TurnStopReason::Interrupted, crate::transcript::TURN_STOPPED),
        (TurnStopReason::Failure, crate::transcript::TURN_ENDED),
        (TurnStopReason::LimitReached, crate::transcript::TURN_ENDED),
    ] {
        let mut app = app();
        app.apply_event(&ApiEvent::ToolStart {
            session_id: "s1".into(),
            call_id: "c1".into(),
            name: "bash".into(),
        });
        app.apply_event(&ApiEvent::ToolExec {
            session_id: "s1".into(),
            call_id: "c1".into(),
            name: "bash".into(),
        });
        app.apply_event(&ApiEvent::TurnStopped {
            session_id: "s1".into(),
            reason,
            message: "stopped".into(),
            provider_stop_reason: None,
        });
        let Some(crate::transcript::Item::Tool(call)) = app.transcript.items().first() else {
            panic!("no tool line");
        };
        assert!(call.executing);
        assert_eq!(call.state, ToolState::Failed(expected.to_string()), "{reason:?}");
    }
}

/// A closed connection the bridge is dialling again reads as a retry in
/// progress, and a retry that gave up reads as the failure it is.
#[test]
fn the_banner_follows_a_reconnect_from_retry_to_failure() {
    let mut app = app();
    app.disconnect("the harness connection closed");
    app.reconnecting();
    assert!(app.reconnecting);
    assert_eq!(app.banner.as_deref(), Some("reconnecting"));
    app.reconnect_failed("cannot reach /tmp/horon.sock".to_string());
    assert!(!app.reconnecting);
    assert!(app.disconnected);
    assert_eq!(app.banner.as_deref(), Some("cannot reach /tmp/horon.sock"));
}

/// A spinner that is on screen keeps turning without a turn in flight: the
/// banner while the bridge redials and a list still loading its rows both ask
/// the loop for frames, and an idle screen asks for none.
#[test]
fn a_reconnect_or_a_loading_list_keeps_the_spinner_turning() {
    use crate::overlays::picker::{Kind, Picker};
    let mut app = app();
    assert!(!app.animating());
    app.reconnecting = true;
    app.banner = Some("reconnecting".to_string());
    assert!(app.animating());
    // A banner cleared while the bridge still redials leaves no spinner.
    app.banner = None;
    assert!(!app.animating());
    app.reconnecting = false;
    app.picker = Some(Picker::loading(Kind::Sessions, "Sessions", "no sessions"));
    assert!(app.animating());
    app.picker = None;
    assert!(!app.animating());
}

fn run(app: &mut App, line: &str) {
    app.input.insert_text(line);
    app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
}

/// `/clear` empties the pane, not the conversation: the answer it took off the
/// screen is still the one `/copy` copies and `/note` notes, under its place.
#[test]
fn a_cleared_pane_leaves_its_messages_to_copy_and_note() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app();
    app.session_id = Some("s1".to_string());
    app.notes = crate::notes::NoteStore::at(dir.path().join("notes.json"));
    app.transcript.push_user("question");
    app.transcript.push_assistant("see https://example.com/a");
    run(&mut app, "/clear");
    assert!(app.transcript.items().is_empty());

    run(&mut app, "/copy last");
    assert_eq!(
        app.take_copy().map(|copy| copy.text).as_deref(),
        Some("see https://example.com/a")
    );
    app.transcript.push_assistant("the next answer");
    run(&mut app, "/note add a1 check the link");
    run(&mut app, "/note add newest");
    let notes: Vec<String> = app
        .notes
        .notes("s1")
        .map(|(_, note)| format!("{} {}", note.address, note.text))
        .collect();
    assert!(notes.contains(&"a1 check the link".to_string()), "{notes:?}");
    assert!(notes.contains(&"a2 newest".to_string()), "{notes:?}");
}

/// A number the setting ignores is refused in the editor, with the range.
#[test]
fn the_settings_screen_refuses_a_number_out_of_its_range() {
    let mut app = app();
    app.open_settings();
    let press = |app: &mut App, code| app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    for character in "/max fps".chars() {
        press(&mut app, KeyCode::Char(character));
    }
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Enter);
    for character in "99".chars() {
        press(&mut app, KeyCode::Char(character));
    }
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.take_setting_change(), None, "a value the setting ignores was saved");
    press(&mut app, KeyCode::Backspace);
    press(&mut app, KeyCode::Backspace);
    press(&mut app, KeyCode::Enter);
    let change = app.take_setting_change().expect("the default is in range");
    assert_eq!(change.id, "motion.max_fps");
}

//! `enter` steering a message into the running turn: what leaves at once,
//! what the rows show until the turn reads it, what a refusal restores, and
//! what a fresh submit does to a held view.
//!
//! Every test drives a real [`App`] the way the interface does, so the key, the
//! steer records, the transcript rows and the turn-end pass are exercised
//! together. Nothing here talks to a harness: the bridge's own half is pinned
//! beside it in `sdk_bridge::steer_tests`.

use std::sync::mpsc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use horon_agent_sdk::api::ApiEvent;

use super::{Action, App};
use crate::sdk_bridge::{AttachedSession, Incoming};
use crate::transcript::Item;

fn app() -> App {
    let (_sender, receiver) = mpsc::channel::<Incoming>();
    App::new("socket · session_a".to_string(), receiver)
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// Type a whole line and press Enter, as a user would.
fn submit(app: &mut App, line: &str) -> Option<Action> {
    app.input.set_text(line);
    app.on_key(key(KeyCode::Enter))
}

/// Press `esc`.
fn esc(app: &mut App) -> Option<Action> {
    app.on_key(key(KeyCode::Esc))
}

/// Mark the turn as running, as the submit that started one does.
fn running(app: &mut App) {
    app.pending_turn = true;
}

fn queued(app: &App) -> Vec<&str> {
    app.queue.iter().map(|message| message.text.as_str()).collect()
}

/// The message rows the transcript holds, queued and sent, in display order.
fn conversation(app: &App) -> Vec<String> {
    app.transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            Item::User(text) => Some(format!("user {text}")),
            Item::Queued(text) => Some(format!("queued {text}")),
            _ => None,
        })
        .collect()
}

/// The last line a command or a failure left in the transcript.
fn last_line(app: &App) -> String {
    match app.transcript.items().last() {
        Some(Item::Notice(text)) | Some(Item::Warning(text)) => text.clone(),
        other => panic!("expected a notice or a warning, got {other:?}"),
    }
}

/// The id and text of the steer a submit produced.
fn steer_of(action: Option<Action>) -> (String, String) {
    match action {
        Some(Action::Steer { id, text, .. }) => (id, text),
        other => panic!("expected a steer, got {other:?}"),
    }
}

/// The daemon reporting that the turn read the steers `ids` names.
fn injected(app: &mut App, ids: &[&str], point: &str) {
    app.apply_event(&ApiEvent::SoftInterruptInjected {
        session_id: "session_a".to_string(),
        client_ids: ids.iter().map(|id| id.to_string()).collect(),
        point: point.to_string(),
        tools_skipped: None,
        notice: None,
        display_role: None,
    });
}

fn attached(session_id: &str) -> AttachedSession {
    AttachedSession {
        description: format!("socket · {session_id}"),
        session_id: session_id.to_string(),
        status: "idle".to_string(),
        model: None,
        effort: None,
        history: Vec::new(),
        title: None,
    }
}

fn turn_done() -> ApiEvent {
    ApiEvent::TurnDone {
        session_id: "session_a".to_string(),
        pending_soft_interrupts: None,
    }
}

#[test]
fn enter_during_a_turn_steers_at_once() {
    let mut app = app();
    running(&mut app);

    let (id, text) = steer_of(submit(&mut app, "also do this"));

    assert_eq!(text, "also do this");
    assert!(!id.is_empty());
    assert!(queued(&app).is_empty(), "the message waited for the turn to end");
    // The row waits above the editor until the turn reads it.
    assert_eq!(conversation(&app), ["queued also do this"]);
    assert_eq!(app.steering_messages().len(), 1);
}

#[test]
fn an_injected_steer_is_drawn_as_sent() {
    let mut app = app();
    running(&mut app);
    let (id, _) = steer_of(submit(&mut app, "also do this"));

    // Acceptance is not delivery: the row keeps waiting.
    app.steer_accepted(&id, true);
    assert_eq!(conversation(&app), ["queued also do this"]);

    injected(&mut app, &[&id], "D");
    assert_eq!(conversation(&app), ["user also do this"]);
    assert!(app.steering_messages().is_empty());
}

#[test]
fn several_messages_steer_one_by_one_in_their_own_order() {
    let mut app = app();
    running(&mut app);
    let (first, first_text) = steer_of(submit(&mut app, "first"));
    let (second, second_text) = steer_of(submit(&mut app, "second"));

    assert_eq!((first_text.as_str(), second_text.as_str()), ("first", "second"));
    assert_ne!(first, second, "two messages shared one id");

    injected(&mut app, &[&first, &second], "D");
    assert_eq!(conversation(&app), ["user first", "user second"]);
}

#[test]
fn esc_with_an_empty_queue_cancels_the_turn() {
    let mut app = app();
    running(&mut app);
    assert_eq!(esc(&mut app), Some(Action::Cancel));
    assert_eq!(last_line(&app), "cancelling the turn");
}

#[test]
fn esc_with_no_turn_leaves_the_client_alone() {
    let mut app = app();
    assert_eq!(esc(&mut app), None);
    assert!(app.running, "esc left the client");
    assert!(app.transcript.items().is_empty());
}

#[test]
fn a_refused_steer_goes_back_in_front_of_the_follow_ups() {
    let mut app = app();
    running(&mut app);
    let (id, _) = steer_of(submit(&mut app, "first"));
    app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    assert!(queued(&app).is_empty(), "ctrl+q with an empty draft queued something");
    app.input.set_text("queued after");
    assert_eq!(
        app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)),
        None
    );
    assert_eq!(queued(&app), ["queued after"]);

    app.steer_refused(&id, "could not send the message into the turn: refused", false);

    assert_eq!(queued(&app), ["first", "queued after"]);
    // Its own row is still the one drawn: nothing was retracted and nothing
    // was drawn a second time.
    assert_eq!(conversation(&app), ["queued first", "queued queued after"]);
    assert_eq!(last_line(&app), "could not send the message into the turn: refused");

    // It leaves first at the next turn boundary, as a plain send.
    app.apply_event(&turn_done());
    assert_eq!(app.take_queued(), Some(Action::Send("first".to_string())));
}

#[test]
fn a_refused_steer_after_a_session_change_goes_to_the_editor() {
    let mut app = app();
    app.session_id = Some("session_a".to_string());
    running(&mut app);
    let (id, _) = steer_of(submit(&mut app, "for the old session"));

    app.attach_session(attached("session_b"), false);
    app.steer_refused(&id, "the session changed before the request was sent", false);

    assert!(
        queued(&app).is_empty(),
        "the old session's message entered the new session's queue"
    );
    assert!(
        !conversation(&app).iter().any(|row| row.contains("for the old session")),
        "the old session's message was drawn in the new one"
    );
    assert_eq!(app.input.text(), "for the old session");
    assert_eq!(
        last_line(&app),
        "the session changed before the request was sent; it is back in the editor"
    );
}

#[test]
fn a_steered_message_is_not_sent_again_when_the_turn_ends() {
    let mut app = app();
    running(&mut app);
    let (id, _) = steer_of(submit(&mut app, "only once"));
    app.steer_accepted(&id, true);
    injected(&mut app, &[&id], "D");

    app.apply_event(&turn_done());

    // A turn that ended by itself kept what it read: nothing is taken back,
    // nothing is sent again.
    assert!(app.outbox.is_empty(), "a read message was taken back");
    assert_eq!(app.take_queued(), None, "the steered message was sent twice");
    assert!(app.steers.is_empty());
}

#[test]
fn a_held_model_and_effort_still_leave_when_a_steered_turn_ends() {
    let mut app = app();
    running(&mut app);
    let (id, _) = steer_of(submit(&mut app, "hurry up"));
    app.steer_accepted(&id, true);
    injected(&mut app, &[&id], "D");
    app.model_after_turn = Some("mock-model".to_string());
    app.effort_after_turn = Some("high".to_string());

    app.apply_event(&turn_done());

    assert_eq!(app.take_queued(), Some(Action::Model("mock-model".to_string())));
    assert_eq!(app.take_queued(), Some(Action::Effort("high".to_string())));
    assert_eq!(app.take_queued(), None);
}

#[test]
fn a_submitted_message_brings_a_held_view_back_to_the_end() {
    let mut app = app();
    app.scroll.up(3);
    assert!(!app.scroll.is_following(), "the view did not leave the end");

    submit(&mut app, "hello");

    assert!(
        app.scroll.is_following(),
        "the view stayed held above the message just sent"
    );
}

#[test]
fn a_message_steered_into_a_turn_also_follows_the_end() {
    let mut app = app();
    running(&mut app);
    app.scroll.up(3);

    submit(&mut app, "steered");

    assert!(app.scroll.is_following());
}

#[test]
fn a_listing_keeps_the_view_where_the_user_put_it() {
    let mut app = app();
    app.scroll.up(3);
    submit(&mut app, "/keys");
    assert!(
        !app.scroll.is_following(),
        "the key listing pulled the view back to the end"
    );

    app.scroll.up(3);
    submit(&mut app, "/help");
    assert!(
        !app.scroll.is_following(),
        "the help listing pulled the view back to the end"
    );
}

#[test]
fn soft_interrupt_injected_with_notice_shows_the_notice() {
    let mut app = app();
    app.apply_event(&ApiEvent::SoftInterruptInjected {
        session_id: "session_a".to_string(),
        client_ids: Vec::new(),
        point: "native_tool_retry".to_string(),
        tools_skipped: None,
        notice: Some("call native tools instead of plain text".to_string()),
        display_role: Some("system".to_string()),
    });
    assert_eq!(last_line(&app), "call native tools instead of plain text");

    let count_before = app.transcript.items().len();
    app.apply_event(&ApiEvent::SoftInterruptInjected {
        session_id: "session_a".to_string(),
        client_ids: Vec::new(),
        point: "C".to_string(),
        tools_skipped: Some(1),
        notice: None,
        display_role: None,
    });
    assert_eq!(app.transcript.items().len(), count_before);
}

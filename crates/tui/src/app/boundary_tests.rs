//! What the client does where a turn ends and a session changes, both of which
//! can land on either side of the other.
//!
//! A steer is answered for the session it was made in, a held model or effort
//! change leaves one pass after the turn ends, and a turn that ended before it
//! read what others sent into it says so. Each test here drives a real [`App`]
//! through those crossings and pins what the interface shows and sends.

use std::sync::mpsc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use horon_agent_sdk::api::ApiEvent;

use super::{Action, App};
use crate::sdk_bridge::{AttachedSession, Incoming, WithdrawPurpose};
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

/// The id a submitted steer carries, and the session it names.
fn steer_of(action: Option<Action>) -> (String, Option<String>) {
    match action {
        Some(Action::Steer { id, session_id, .. }) => (id, session_id),
        other => panic!("expected a steer, got {other:?}"),
    }
}

/// The daemon reporting that the turn read the steers `ids` names.
fn injected(app: &mut App, ids: &[&str]) {
    app.apply_event(&ApiEvent::SoftInterruptInjected {
        session_id: "session_a".to_string(),
        client_ids: ids.iter().map(|id| id.to_string()).collect(),
        point: "D".to_string(),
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

/// A turn end, with the leftover soft-interrupt count the daemon reported.
fn turn_done(pending: Option<u32>) -> ApiEvent {
    ApiEvent::TurnDone {
        session_id: "session_a".to_string(),
        pending_soft_interrupts: pending,
    }
}

/// The notice a turn end leaves when the daemon still held a soft interrupt.
const LATE_STEER: &str = "the turn ended before reading everything sent into it; the next turn carries the rest";

/// The notices the transcript holds about input the turn did not reach.
fn late_steer_notices(app: &App) -> Vec<&str> {
    app.transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            Item::Notice(text) if text == LATE_STEER => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn enter_steers_the_new_session_while_the_old_steer_is_unanswered() {
    let mut app = app();
    app.session_id = Some("session_a".to_string());
    running(&mut app);
    let (_, old) = steer_of(submit(&mut app, "for the old session"));
    assert_eq!(old.as_deref(), Some("session_a"));

    app.attach_session(attached("session_b"), false);
    running(&mut app);

    let (_, new) = steer_of(submit(&mut app, "for the new session"));
    assert_eq!(new.as_deref(), Some("session_b"), "the steer named the session left");
    assert_eq!(conversation(&app), ["queued for the new session"]);
    assert_eq!(
        app.steering_messages().len(),
        1,
        "the old session's steer was listed in the new dock"
    );
}

#[test]
fn a_late_steer_of_the_old_session_promotes_nothing_in_the_new_one() {
    let mut app = app();
    app.session_id = Some("session_a".to_string());
    running(&mut app);
    let (id, _) = steer_of(submit(&mut app, "for the old session"));

    app.attach_session(attached("session_b"), false);
    app.steer_accepted(&id, true);
    injected(&mut app, &[&id]);

    assert!(
        conversation(&app).is_empty(),
        "the old session's message was drawn in the new one"
    );
    assert!(app.steers.is_empty(), "a settled steer of the old session was kept");
}

#[test]
fn a_lost_connection_does_not_restore_the_steer_of_the_session_left() {
    let mut app = app();
    app.session_id = Some("session_a".to_string());
    running(&mut app);
    steer_of(submit(&mut app, "left behind"));

    app.attach_session(attached("session_b"), false);
    app.disconnect("the event stream ended");

    assert!(queued(&app).is_empty(), "the old session's text entered the new queue");
    assert!(
        !conversation(&app).iter().any(|row| row.contains("left behind")),
        "the old session's message was drawn in the new one"
    );
}

#[test]
fn a_late_refusal_of_the_older_steer_does_not_touch_the_new_one_with_the_same_text() {
    let mut app = app();
    app.session_id = Some("session_a".to_string());
    running(&mut app);
    let (old, _) = steer_of(submit(&mut app, "same text"));

    app.attach_session(attached("session_b"), false);
    running(&mut app);
    let (new, _) = steer_of(submit(&mut app, "same text"));
    assert_ne!(old, new);

    // The bridge answers the steer of the left session first. Its refusal
    // settles that record by id, not the one this session is waiting on.
    app.steer_refused(&old, "could not send the message into the turn: refused", false);
    assert!(queued(&app).is_empty(), "the old refusal entered the new queue");
    assert_eq!(conversation(&app), ["queued same text"]);

    app.steer_accepted(&new, true);
    app.apply_event(&ApiEvent::SoftInterruptInjected {
        session_id: "session_b".to_string(),
        client_ids: vec![new.clone()],
        point: "D".to_string(),
        tools_skipped: None,
        notice: None,
        display_role: None,
    });
    assert_eq!(conversation(&app), ["user same text"]);
}

#[test]
fn a_refusal_of_the_steer_left_behind_leaves_the_new_queue_alone() {
    let mut app = app();
    app.session_id = Some("session_a".to_string());
    running(&mut app);
    let (old, _) = steer_of(submit(&mut app, "for the old session"));

    app.attach_session(attached("session_b"), false);
    running(&mut app);
    steer_of(submit(&mut app, "for the new session"));

    app.steer_refused(&old, "could not send the message into the turn: refused", false);

    assert!(queued(&app).is_empty(), "the old session's text entered the new queue");
    // The old message is not lost: it is in the editor, said once.
    assert_eq!(app.input.text(), "for the old session");
    assert_eq!(
        last_line(&app),
        "could not send the message into the turn: refused; it is back in the editor"
    );
    assert_eq!(conversation(&app), ["queued for the new session"]);
}

#[test]
fn a_lost_connection_keeps_an_accepted_steer_out_of_the_queue() {
    let mut app = app();
    app.session_id = Some("session_a".to_string());
    running(&mut app);
    let (id, _) = steer_of(submit(&mut app, "held by the daemon"));
    app.steer_accepted(&id, true);

    app.disconnect("the event stream ended");

    // The daemon holds it; the reconnect takes it back, so a copy in the
    // queue would send it twice.
    assert!(queued(&app).is_empty());
    assert_eq!(app.steering_messages().len(), 1);
}

#[test]
fn a_held_effort_holds_back_a_session_change() {
    let mut app = app();
    running(&mut app);
    assert_eq!(submit(&mut app, "/effort high"), None);
    assert_eq!(app.effort_after_turn.as_deref(), Some("high"));

    // What a turn end leaves behind: the flag is down and the level is still
    // waiting for its own pass.
    app.pending_turn = false;

    assert_eq!(submit(&mut app, "/new"), None);
    assert!(
        !app.take_pending_new_session(),
        "a refused change still claimed a session"
    );
    assert_eq!(
        last_line(&app),
        "a held model or effort change is still being applied; /new works in a moment"
    );
}

#[test]
fn a_session_change_waits_until_both_held_values_have_left() {
    let mut app = app();
    running(&mut app);
    assert_eq!(submit(&mut app, "/model mock-large"), None);
    assert_eq!(submit(&mut app, "/effort high"), None);
    app.pending_turn = false;

    assert_eq!(app.take_queued(), Some(Action::Model("mock-large".to_string())));
    assert_eq!(
        submit(&mut app, "/resume"),
        None,
        "the list opened with a change still held"
    );
    assert_eq!(
        last_line(&app),
        "a held model or effort change is still being applied; /resume works in a moment"
    );

    assert_eq!(app.take_queued(), Some(Action::Effort("high".to_string())));
    assert_eq!(
        submit(&mut app, "/resume session_b"),
        Some(Action::Attach("session_b".to_string()))
    );
}

#[test]
fn the_running_turn_refusal_keeps_its_own_sentence() {
    let mut app = app();
    running(&mut app);
    app.model_after_turn = Some("mock-model".to_string());

    assert_eq!(submit(&mut app, "/new"), None);
    assert_eq!(last_line(&app), "the turn is still running; /new works once it ends");
}

#[test]
fn a_turn_that_left_others_input_queued_says_the_next_turn_carries_it() {
    let mut app = app();
    running(&mut app);

    // Another client's interrupt or a background result is still queued.
    app.apply_event(&turn_done(Some(1)));

    assert_eq!(last_line(&app), LATE_STEER);
    assert_eq!(
        late_steer_notices(&app),
        [LATE_STEER],
        "the notice was printed more than once"
    );
}

#[test]
fn a_soft_interrupt_count_is_not_reported_as_a_number_of_messages() {
    let mut app = app();
    running(&mut app);

    // The queue also holds background results and other clients' interrupts,
    // so a count above one need not mean several messages were typed.
    app.apply_event(&turn_done(Some(3)));

    assert_eq!(
        late_steer_notices(&app),
        [LATE_STEER],
        "a larger count changed the sentence"
    );
}

#[test]
fn a_turn_that_reached_every_steer_says_nothing_extra() {
    for pending in [None, Some(0)] {
        let mut app = app();
        running(&mut app);
        let (id, _) = steer_of(submit(&mut app, "read it"));
        app.steer_accepted(&id, true);
        injected(&mut app, &[&id]);

        app.apply_event(&turn_done(pending));

        assert!(
            late_steer_notices(&app).is_empty(),
            "a turn that read the steer said one arrived late"
        );
    }
}

#[test]
fn a_steer_this_client_takes_back_is_not_reported_as_late() {
    let mut app = app();
    running(&mut app);
    let (id, _) = steer_of(submit(&mut app, "not read yet"));
    app.steer_accepted(&id, true);

    // The daemon counts this client's own steer; the client takes it back and
    // sends it again, so nothing else is waiting.
    app.apply_event(&turn_done(Some(1)));

    assert!(late_steer_notices(&app).is_empty());
    assert_eq!(
        app.outbox.pop_front(),
        Some(Action::Withdraw {
            ids: vec![id],
            purpose: WithdrawPurpose::Resend,
            session_id: None,
        })
    );
}

#[test]
fn a_steer_made_before_the_identity_event_settles_when_it_arrives() {
    let mut app = app();
    assert!(app.session_id.is_none());
    running(&mut app);
    let (id, session) = steer_of(submit(&mut app, "early"));
    assert_eq!(session, None);

    // The identity event names the session after the steer left; an unknown id
    // never proves a change, so the injection still settles the row.
    app.session_id = Some("session_a".to_string());
    app.steer_accepted(&id, true);
    injected(&mut app, &[&id]);

    assert_eq!(conversation(&app), ["user early"]);
}

#[test]
fn a_refusal_after_the_turn_ends_waits_for_the_next_turn() {
    let mut app = app();
    running(&mut app);
    let (id, _) = steer_of(submit(&mut app, "late"));

    app.apply_event(&turn_done(None));
    assert_eq!(app.take_queued(), None, "nothing was queued to send");

    app.steer_refused(&id, "could not send the message into the turn: refused", false);

    assert_eq!(queued(&app), ["late"]);
    assert_eq!(app.take_queued(), Some(Action::Send("late".to_string())));
}

#[test]
fn two_messages_with_the_same_text_are_two_steers() {
    let mut app = app();
    running(&mut app);
    let (first, _) = steer_of(submit(&mut app, "same"));
    let (second, _) = steer_of(submit(&mut app, "same"));
    assert_ne!(first, second);

    injected(&mut app, &[&first]);
    assert_eq!(conversation(&app), ["queued same", "user same"]);
    injected(&mut app, &[&second]);
    assert_eq!(conversation(&app), ["user same", "user same"]);
}

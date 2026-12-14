//! Input typed while a turn runs, delivered the way oh-my-pi delivers it.
//!
//! Each test drives a real [`App`] with the keys a user presses, the events the
//! daemon streams and the answers the bridge returns, and pins what is sent,
//! what the conversation shows and where every typed message ends up: read by
//! the turn, sent again, waiting for the turn to end, or back in the editor.
//! Nothing here talks to a harness; the daemon's half (delivery points,
//! withdrawing by id under the queue lock) is pinned in `horon-agent-app-core`.

use std::sync::mpsc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use horon_agent_sdk::api::{ApiEvent, ErrorCode, TurnStopReason};

use super::{Action, App};
use crate::sdk_bridge::{AttachedSession, Incoming, WithdrawPurpose};
use crate::transcript::Item;

fn app() -> App {
    let (_sender, receiver) = mpsc::channel::<Incoming>();
    App::new("socket · s1".to_string(), receiver)
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// Type a whole line and press `enter`.
fn submit(app: &mut App, line: &str) -> Option<Action> {
    app.input.set_text(line);
    app.on_key(key(KeyCode::Enter))
}

/// Type a whole line and press `ctrl+q`, the follow-up key.
fn follow_up(app: &mut App, line: &str) -> Option<Action> {
    app.input.set_text(line);
    app.on_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL))
}

fn alt_up(app: &mut App) -> Option<Action> {
    app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT))
}

fn esc(app: &mut App) -> Option<Action> {
    app.on_key(key(KeyCode::Esc))
}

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

fn notices(app: &App) -> Vec<&str> {
    app.transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            Item::Notice(text) | Item::Warning(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The id a steer carries, panicking on anything else.
fn steer_id(action: Option<Action>) -> String {
    match action {
        Some(Action::Steer { id, .. }) => id,
        other => panic!("expected a steer, got {other:?}"),
    }
}

/// Steer `line` into the running turn and have the daemon accept it.
fn accepted_steer(app: &mut App, line: &str) -> String {
    let id = steer_id(submit(app, line));
    app.steer_accepted(&id, true);
    id
}

/// The actions an event or an answer left for the loop's next pass.
fn drain(app: &mut App) -> Vec<Action> {
    app.outbox.drain(..).collect()
}

fn injected(app: &mut App, ids: &[&str], point: &str) {
    app.apply_event(&ApiEvent::SoftInterruptInjected {
        session_id: "s1".to_string(),
        client_ids: ids.iter().map(|id| id.to_string()).collect(),
        point: point.to_string(),
        tools_skipped: None,
        notice: None,
        display_role: None,
    });
}

fn turn_done(app: &mut App) {
    app.apply_event(&ApiEvent::TurnDone {
        session_id: "s1".to_string(),
        pending_soft_interrupts: None,
    });
}

fn turn_stopped(app: &mut App, reason: TurnStopReason) {
    app.apply_event(&ApiEvent::TurnStopped {
        session_id: "s1".to_string(),
        reason,
        message: "the turn stopped".to_string(),
        provider_stop_reason: None,
    });
}

fn withdraw(ids: &[&str], purpose: WithdrawPurpose) -> Action {
    Action::Withdraw {
        ids: ids.iter().map(|id| id.to_string()).collect(),
        purpose,
        session_id: None,
    }
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|id| id.to_string()).collect()
}

/// The texts of the steers among `actions`, in order.
fn steered_texts(actions: &[Action]) -> Vec<&str> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::Steer { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_steer_the_turn_never_read_is_sent_first_when_the_turn_ends() {
    let mut app = app();
    running(&mut app);
    let late = accepted_steer(&mut app, "first");
    assert_eq!(follow_up(&mut app, "after"), None);

    turn_done(&mut app);
    assert_eq!(drain(&mut app), [withdraw(&[&late], WithdrawPurpose::Resend)]);
    assert_eq!(
        app.take_queued(),
        None,
        "the follow-up overtook the steer being taken back"
    );

    app.withdrawn(&ids(&[&late]), &[], WithdrawPurpose::Resend);
    let resent = drain(&mut app);
    assert_eq!(steered_texts(&resent), ["first"]);
    assert_eq!(app.take_queued(), None, "the follow-up overtook the steer sent again");

    // The steer finds the session idle and starts the next turn.
    let again = steer_id(resent.into_iter().next());
    assert_ne!(again, late, "the message went out again under the old id");
    app.steer_accepted(&again, true);
    injected(&mut app, &[&again], "turn_start");
    assert!(app.pending_turn, "the turn the steer started was not drawn as running");
    // A read message joins the conversation where the turn read it, after
    // the waiting row of the follow-up typed before.
    assert_eq!(conversation(&app), ["queued after", "user first"]);
    assert_eq!(app.take_queued(), None);

    turn_done(&mut app);
    assert!(drain(&mut app).is_empty(), "a read steer was taken back");
    assert_eq!(app.take_queued(), Some(Action::Send("after".to_string())));
}

#[test]
fn a_steer_that_starts_a_turn_marks_the_turn_running() {
    let mut app = app();
    running(&mut app);
    let late = accepted_steer(&mut app, "start with this");
    turn_done(&mut app);
    drain(&mut app);
    app.withdrawn(&ids(&[&late]), &[], WithdrawPurpose::Resend);
    let again = steer_id(drain(&mut app).into_iter().next());
    assert!(!app.pending_turn);

    // A message typed before the injection still steers: the daemon may be
    // starting a turn with the first one, and a plain send would race it.
    let next = steer_id(submit(&mut app, "and this"));

    injected(&mut app, &[&again], "turn_start");
    assert!(app.pending_turn);
    injected(&mut app, &[&next], "D");
    assert_eq!(conversation(&app), ["user start with this", "user and this"]);
}

#[test]
fn a_follow_up_waits_for_the_turn_end() {
    for chord in [
        KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL),
    ] {
        let mut app = app();
        running(&mut app);
        app.input.set_text("later");
        assert_eq!(app.on_key(chord), None, "{chord:?} sent something during the turn");
        assert_eq!(queued(&app), ["later"]);
        assert!(app.steers.is_empty(), "{chord:?} steered the message");
        assert_eq!(conversation(&app), ["queued later"]);

        turn_done(&mut app);
        assert_eq!(app.take_queued(), Some(Action::Send("later".to_string())));
        assert_eq!(conversation(&app), ["user later"]);
    }
}

#[test]
fn an_arrow_prefix_queues_each_list_item() {
    let mut app = app();
    running(&mut app);

    assert_eq!(submit(&mut app, "=>\n1. one\n2. two"), None);
    assert_eq!(queued(&app), ["one", "two"]);
    assert!(app.steers.is_empty());

    assert_eq!(submit(&mut app, "-> three"), None);
    assert_eq!(queued(&app), ["one", "two", "three"]);

    // One per turn end, in order.
    turn_done(&mut app);
    assert_eq!(app.take_queued(), Some(Action::Send("one".to_string())));
    turn_done(&mut app);
    assert_eq!(app.take_queued(), Some(Action::Send("two".to_string())));
}

#[test]
fn an_idle_follow_up_sends_the_first_message_now() {
    let mut app = app();

    assert_eq!(
        submit(&mut app, "=>\n1. now\n2. after"),
        Some(Action::Send("now".to_string()))
    );
    assert_eq!(queued(&app), ["after"]);
}

#[test]
fn an_empty_enter_stops_the_turn_and_delivers_the_queue() {
    let mut app = app();
    running(&mut app);
    let read = accepted_steer(&mut app, "read already");
    injected(&mut app, &[&read], "D");
    let unread = accepted_steer(&mut app, "not read yet");
    follow_up(&mut app, "after");

    assert_eq!(submit(&mut app, ""), Some(Action::Cancel));

    turn_stopped(&mut app, TurnStopReason::Interrupted);
    turn_done(&mut app);
    // The stopped turn rolled back what it had read, so both come back.
    assert_eq!(drain(&mut app), [withdraw(&[&read, &unread], WithdrawPurpose::Resend)]);

    app.withdrawn(&ids(&[&read, &unread]), &[], WithdrawPurpose::Resend);
    let resent = drain(&mut app);
    assert_eq!(steered_texts(&resent), ["read already", "not read yet"]);
    assert!(
        !conversation(&app).contains(&"user read already".to_string()),
        "the rolled back message is still drawn as read"
    );
    assert!(app.input.text().is_empty(), "delivering the queue filled the editor");
    assert_eq!(app.take_queued(), None, "the follow-up overtook the steers");
}

#[test]
fn an_empty_enter_with_nothing_queued_does_nothing() {
    let mut app = app();
    running(&mut app);
    assert_eq!(submit(&mut app, ""), None);
    assert!(app.pending_turn);
}

#[test]
fn esc_returns_the_queue_to_the_editor_and_cancels() {
    let mut app = app();
    running(&mut app);
    let steer = accepted_steer(&mut app, "steered");
    follow_up(&mut app, "follow");
    app.input.set_text("draft");

    assert_eq!(esc(&mut app), Some(Action::Cancel));
    // The follow-up is back at once, ahead of the draft.
    assert_eq!(app.input.text(), "follow\n\ndraft");
    assert!(queued(&app).is_empty());

    turn_stopped(&mut app, TurnStopReason::Interrupted);
    turn_done(&mut app);
    assert_eq!(drain(&mut app), [withdraw(&[&steer], WithdrawPurpose::Editor)]);

    app.withdrawn(&ids(&[&steer]), &[], WithdrawPurpose::Editor);
    assert_eq!(app.input.text(), "steered\n\nfollow\n\ndraft");
    assert!(conversation(&app).is_empty(), "a returned message is still drawn");
    assert!(drain(&mut app).is_empty(), "a returned message was sent again");
    assert_eq!(app.take_queued(), None);
}

#[test]
fn a_cancelled_turn_takes_back_steers_it_had_injected() {
    let mut app = app();
    running(&mut app);
    let steer = accepted_steer(&mut app, "read then rolled back");
    injected(&mut app, &[&steer], "D");
    assert_eq!(conversation(&app), ["user read then rolled back"]);

    esc(&mut app);
    turn_stopped(&mut app, TurnStopReason::Interrupted);
    turn_done(&mut app);
    assert_eq!(drain(&mut app), [withdraw(&[&steer], WithdrawPurpose::Editor)]);

    app.withdrawn(&ids(&[&steer]), &[], WithdrawPurpose::Editor);
    assert!(conversation(&app).is_empty(), "the rolled back message is still drawn");
    assert_eq!(app.input.text(), "read then rolled back");
}

#[test]
fn a_failed_turn_gives_its_steers_back_instead_of_resending() {
    let mut app = app();
    running(&mut app);
    let steer = accepted_steer(&mut app, "keep me");

    turn_stopped(&mut app, TurnStopReason::Failure);
    turn_done(&mut app);
    assert_eq!(drain(&mut app), [withdraw(&[&steer], WithdrawPurpose::Editor)]);

    app.withdrawn(&ids(&[&steer]), &[], WithdrawPurpose::Editor);
    assert_eq!(app.input.text(), "keep me");
    assert!(drain(&mut app).is_empty(), "a failed turn's steer was sent again");
}

#[test]
fn a_turn_that_kept_what_it_read_settles_its_steers() {
    let mut app = app();
    running(&mut app);
    let steer = accepted_steer(&mut app, "kept");
    injected(&mut app, &[&steer], "B");

    turn_done(&mut app);

    assert!(drain(&mut app).is_empty());
    assert!(app.steers.is_empty());
    assert_eq!(conversation(&app), ["user kept"]);
}

#[test]
fn alt_up_takes_back_the_newest_steer_first() {
    let mut app = app();
    running(&mut app);
    let older = accepted_steer(&mut app, "older");
    let newer = accepted_steer(&mut app, "newer");
    follow_up(&mut app, "queued");

    assert_eq!(alt_up(&mut app), Some(withdraw(&[&newer], WithdrawPurpose::Editor)));
    app.withdrawn(&ids(&[&newer]), &[], WithdrawPurpose::Editor);
    assert_eq!(app.input.text(), "newer");
    assert_eq!(conversation(&app), ["queued older", "queued queued"]);

    app.input.set_text("");
    assert_eq!(alt_up(&mut app), Some(withdraw(&[&older], WithdrawPurpose::Editor)));
    app.withdrawn(&ids(&[&older]), &[], WithdrawPurpose::Editor);
    assert_eq!(app.input.text(), "older");

    // With no steer left, the follow-up comes back as the shorthand that
    // queues it again.
    app.input.set_text("");
    assert_eq!(alt_up(&mut app), None);
    assert_eq!(app.input.text(), "=> queued");
    assert!(queued(&app).is_empty());
    assert!(conversation(&app).is_empty());

    assert_eq!(alt_up(&mut app), None);
    assert_eq!(notices(&app).last(), Some(&"no message is queued"));
}

#[test]
fn alt_up_puts_a_follow_up_ahead_of_a_plain_draft() {
    let mut app = app();
    running(&mut app);
    follow_up(&mut app, "queued");
    app.input.set_text("typing");

    assert_eq!(alt_up(&mut app), None);
    assert_eq!(app.input.text(), "queued\n\ntyping");
}

#[test]
fn a_withdraw_that_lost_the_race_draws_the_message_as_sent() {
    let mut app = app();
    running(&mut app);
    let steer = accepted_steer(&mut app, "too late to take back");
    assert_eq!(alt_up(&mut app), Some(withdraw(&[&steer], WithdrawPurpose::Editor)));

    // The turn read it before the withdraw reached the daemon.
    injected(&mut app, &[&steer], "D");
    app.withdrawn(&[], &ids(&[&steer]), WithdrawPurpose::Editor);

    assert_eq!(conversation(&app), ["user too late to take back"]);
    assert!(
        app.input.text().is_empty(),
        "a message the turn read came back to the editor"
    );
    assert!(app.steers.is_empty());
    assert_eq!(
        notices(&app).last(),
        Some(&"1 message(s) were already read by the turn and stay in the conversation")
    );
}

#[test]
fn an_injection_after_not_queued_draws_the_message_once() {
    let mut app = app();
    running(&mut app);
    let steer = accepted_steer(&mut app, "in flight");
    alt_up(&mut app);

    // The daemon had already moved it into the turn's batch, and the answer
    // arrives before the injection event.
    app.withdrawn(&[], &ids(&[&steer]), WithdrawPurpose::Editor);
    assert_eq!(conversation(&app), ["queued in flight"]);
    assert!(app.input.text().is_empty());

    injected(&mut app, &[&steer], "D");
    assert_eq!(conversation(&app), ["user in flight"]);

    turn_done(&mut app);
    assert!(drain(&mut app).is_empty());
    assert_eq!(conversation(&app), ["user in flight"]);
}

#[test]
fn a_message_no_turn_read_comes_back_when_no_turn_runs() {
    let mut app = app();
    running(&mut app);
    let steer = accepted_steer(&mut app, "lost in between");
    turn_done(&mut app);
    drain(&mut app);

    app.withdrawn(&[], &ids(&[&steer]), WithdrawPurpose::Resend);

    assert_eq!(app.input.text(), "lost in between");
    assert!(conversation(&app).is_empty());
    assert!(app.steers.is_empty());
}

#[test]
fn a_follow_up_waits_while_a_steer_is_unresolved() {
    let mut app = app();
    running(&mut app);
    let late = accepted_steer(&mut app, "late");
    turn_done(&mut app);
    drain(&mut app);
    app.withdrawn(&ids(&[&late]), &[], WithdrawPurpose::Resend);
    let again = steer_id(drain(&mut app).into_iter().next());

    // Idle, but the resent steer may start a turn: the follow-up waits.
    assert_eq!(follow_up(&mut app, "after"), None);
    assert_eq!(queued(&app), ["after"]);
    assert_eq!(app.take_queued(), None);
    app.steer_accepted(&again, true);
    assert_eq!(app.take_queued(), None);

    injected(&mut app, &[&again], "turn_start");
    turn_done(&mut app);
    assert_eq!(app.take_queued(), Some(Action::Send("after".to_string())));
}

#[test]
fn an_unsolicited_error_takes_back_an_accepted_steer_when_no_turn_runs() {
    let mut app = app();
    running(&mut app);
    let late = accepted_steer(&mut app, "never queued");
    turn_done(&mut app);
    drain(&mut app);
    app.withdrawn(&ids(&[&late]), &[], WithdrawPurpose::Resend);
    let again = steer_id(drain(&mut app).into_iter().next());
    app.steer_accepted(&again, true);

    // The daemon acknowledged the request and then failed to queue it.
    app.apply_event(&ApiEvent::Error {
        code: ErrorCode::Internal,
        message: "the interrupt was not accepted durably".to_string(),
        details: None,
    });
    assert_eq!(drain(&mut app), [withdraw(&[&again], WithdrawPurpose::Editor)]);

    app.withdrawn(&[], &ids(&[&again]), WithdrawPurpose::Editor);
    assert_eq!(app.input.text(), "never queued");
    assert_eq!(app.take_queued(), None);
}

#[test]
fn a_daemon_without_ids_draws_a_steer_when_it_accepts_it() {
    let mut app = app();
    running(&mut app);
    let steer = steer_id(submit(&mut app, "untracked"));

    app.steer_accepted(&steer, false);

    assert_eq!(conversation(&app), ["user untracked"]);
    assert!(app.steers.is_empty());
    turn_done(&mut app);
    assert!(drain(&mut app).is_empty(), "an untracked steer was taken back");
}

#[test]
fn a_reload_does_not_send_an_accepted_steer_twice() {
    let mut app = app();
    app.session_id = Some("s1".to_string());
    running(&mut app);
    let steer = accepted_steer(&mut app, "held by the daemon");

    app.disconnect("the harness connection closed");
    assert!(
        queued(&app).is_empty(),
        "the accepted steer was queued for a second send"
    );

    app.reconnected(
        AttachedSession {
            description: "socket · s1".to_string(),
            session_id: "s1".to_string(),
            status: "idle".to_string(),
            model: None,
            effort: None,
            history: Vec::new(),
            title: None,
        },
        None,
        false,
    );
    assert_eq!(
        drain(&mut app),
        [Action::Withdraw {
            ids: ids(&[&steer]),
            purpose: WithdrawPurpose::Resend,
            session_id: Some("s1".to_string()),
        }]
    );
    assert_eq!(conversation(&app), ["queued held by the daemon"]);

    app.withdrawn(&ids(&[&steer]), &[], WithdrawPurpose::Resend);
    let resent = drain(&mut app);
    assert_eq!(steered_texts(&resent), ["held by the daemon"]);
    assert!(queued(&app).is_empty());
}

#[test]
fn a_reconnect_after_esc_returns_the_steers_to_the_editor() {
    let mut app = app();
    app.session_id = Some("s1".to_string());
    running(&mut app);
    let steer = accepted_steer(&mut app, "stop and give back");
    esc(&mut app);
    app.disconnect("the harness connection closed");

    app.reconnected(
        AttachedSession {
            description: "socket · s1".to_string(),
            session_id: "s1".to_string(),
            status: "idle".to_string(),
            model: None,
            effort: None,
            history: Vec::new(),
            title: None,
        },
        None,
        false,
    );
    assert_eq!(
        drain(&mut app),
        [Action::Withdraw {
            ids: ids(&[&steer]),
            purpose: WithdrawPurpose::Editor,
            session_id: Some("s1".to_string()),
        }]
    );
}

#[test]
fn a_replaced_session_hands_the_steers_back_to_the_editor() {
    let mut app = app();
    app.session_id = Some("s1".to_string());
    running(&mut app);
    accepted_steer(&mut app, "the old session had this");
    app.disconnect("the harness connection closed");

    app.reconnected(
        AttachedSession {
            description: "socket · s2".to_string(),
            session_id: "s2".to_string(),
            status: "idle".to_string(),
            model: None,
            effort: None,
            history: Vec::new(),
            title: None,
        },
        None,
        true,
    );

    assert_eq!(app.input.text(), "the old session had this");
    assert!(app.steers.is_empty());
    assert!(drain(&mut app).is_empty());
}

#[test]
fn a_lost_withdraw_keeps_its_steers_for_the_reconnect() {
    let mut app = app();
    app.session_id = Some("s1".to_string());
    running(&mut app);
    let steer = accepted_steer(&mut app, "keep tracking me");
    turn_done(&mut app);
    drain(&mut app);

    app.disconnect("the harness connection closed");
    app.withdraw_failed(&ids(&[&steer]), "could not take back the queued messages: closed");

    assert!(
        app.input.text().is_empty(),
        "the editor got a copy the daemon may deliver"
    );
    assert_eq!(app.steers.len(), 1);
}

/// A client whose `cut` steer lost its answer with the connection, reconnected
/// to the same session; returns the steer's id.
fn reconnected_after_a_cut_steer(app: &mut App) -> String {
    app.session_id = Some("s1".to_string());
    running(app);
    let steer = steer_id(submit(app, "cut"));
    app.disconnect("the harness connection closed");
    app.steer_refused(&steer, "could not send the message into the turn: disconnected", true);
    assert!(
        queued(app).is_empty(),
        "a message the daemon may hold was queued for a second send"
    );
    assert_eq!(app.steering_messages().len(), 1);

    app.reconnected(
        AttachedSession {
            description: "socket · s1".to_string(),
            session_id: "s1".to_string(),
            status: "idle".to_string(),
            model: None,
            effort: None,
            history: Vec::new(),
            title: None,
        },
        None,
        false,
    );
    assert_eq!(
        drain(app),
        [Action::Withdraw {
            ids: ids(&[&steer]),
            purpose: WithdrawPurpose::Resend,
            session_id: Some("s1".to_string()),
        }]
    );
    steer
}

#[test]
fn a_steer_cut_by_a_lost_connection_is_settled_by_the_reconnect() {
    // The daemon had it: it is taken back and sent exactly once.
    let mut held = app();
    let steer = reconnected_after_a_cut_steer(&mut held);
    held.withdrawn(&ids(&[&steer]), &[], WithdrawPurpose::Resend);
    assert_eq!(steered_texts(&drain(&mut held)), ["cut"]);
    assert!(queued(&held).is_empty());
    assert_eq!(held.take_queued(), None);

    // The daemon never had it and no turn runs: it is back in the editor.
    let mut missing = app();
    let steer = reconnected_after_a_cut_steer(&mut missing);
    missing.withdrawn(&[], &ids(&[&steer]), WithdrawPurpose::Resend);
    assert_eq!(missing.input.text(), "cut");
    assert!(queued(&missing).is_empty());
    assert!(missing.steers.is_empty());
}

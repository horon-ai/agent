//! Terminal app behavior under harness events.

use super::*;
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
    });
    app.apply_event(&ApiEvent::ApprovalResolved {
        tool_call_id: None,
        summary: None,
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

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

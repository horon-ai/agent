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

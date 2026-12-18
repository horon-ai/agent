//! Foreground state and replay behavior.

use super::*;
fn idle(hint: &str) -> ServerEvent {
    ServerEvent::ForegroundState {
        session_id: "s".into(),
        running: false,
        run_id: "r".into(),
        start_message_id: None,
        user_content: None,
        awaiting_user: false,
        stop_reason: Some(hint.into()),
        snapshot: false,
    }
}

fn settle(events: Vec<ServerEvent>, hint: &str) -> String {
    let mut observer = StopObserver::default();
    for mut event in events {
        observer.apply(&mut event);
    }
    let mut idle = idle(hint);
    observer.apply(&mut idle);
    let ServerEvent::ForegroundState { stop_reason, .. } = idle else {
        unreachable!()
    };
    stop_reason.expect("the observer always settles a reason")
}

fn stopped(reason: TurnStopReason, provider: Option<&str>) -> ServerEvent {
    ServerEvent::TurnStopped {
        reason,
        message: "m".into(),
        provider_stop_reason: provider.map(str::to_string),
    }
}

/// A History row says it started a turn only to a v2 connection and only
/// when it did; every other row and every other client gets exactly the
/// bytes it got before the marker existed.
#[test]
fn history_rows_mark_turn_starts_for_v2_only() {
    use crate::message::{ContentBlock, Role};
    let stored = |id: &str, turn_start: bool| crate::session::StoredMessage {
        original_input: None,
        arg_repairs: None,
        degradations: None,
        turn_start,
        id: id.to_string(),
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: id.to_string(),
            cache_control: None,
        }],
        display_role: None,
        timestamp: None,
        tool_duration_ms: None,
        token_usage: None,
    };
    let stored = [stored("m1", true), stored("si1", false)];
    let rendered = |index: usize| crate::session::RenderedMessage {
        response_stats: None,
        role: "user".to_string(),
        content: stored[index].id.clone(),
        tool_calls: Vec::new(),
        tool_data: None,
        stored_index: Some(index),
        stored_id: Some(stored[index].id.clone()),
    };
    let row = |index: usize, include_message_ids: bool| {
        serde_json::to_string(&history_message(rendered(index), &stored, include_message_ids)).unwrap()
    };
    assert_eq!(row(0, false), r#"{"role":"user","content":"m1"}"#);
    assert_eq!(row(1, false), r#"{"role":"user","content":"si1"}"#);
    assert_eq!(
        row(0, true),
        r#"{"message_id":"m1","turn_start":true,"role":"user","content":"m1"}"#
    );
    assert_eq!(row(1, true), r#"{"message_id":"si1","role":"user","content":"si1"}"#);
}

#[test]
fn stop_reasons_follow_the_v1_table() {
    assert_eq!(settle(vec![], "end_turn"), "end_turn");
    assert_eq!(settle(vec![], "error"), "error");
    assert_eq!(settle(vec![], "cancelled"), "cancelled");
    assert_eq!(
        settle(
            vec![stopped(TurnStopReason::LimitReached, Some("max_tokens"))],
            "end_turn"
        ),
        "max_tokens"
    );
    assert_eq!(
        settle(vec![stopped(TurnStopReason::LimitReached, None)], "end_turn"),
        "max_turn_requests"
    );
    assert_eq!(
        settle(vec![stopped(TurnStopReason::ProviderGuardrail, None)], "end_turn"),
        "refusal"
    );
    assert_eq!(
        settle(vec![stopped(TurnStopReason::Failure, None)], "end_turn"),
        "error"
    );
    assert_eq!(settle(vec![ServerEvent::Interrupted], "end_turn"), "cancelled");
    assert_eq!(
        settle(vec![stopped(TurnStopReason::LimitReached, Some("length"))], "cancelled"),
        "cancelled"
    );
}

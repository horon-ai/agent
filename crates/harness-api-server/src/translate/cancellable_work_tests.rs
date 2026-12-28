//! The four cancellable-work requests and their three replies, end to end
//! through the bridge, and the history edits a running turn refuses.

use super::*;
use crate::translate::tests::legacy_out;

fn cancellable_state() -> BridgeState {
    BridgeState {
        session_id: Some("s1".into()),
        cancellable_work_api_supported: true,
        ..Default::default()
    }
}

/// Each of the four cancellable-work requests forwards as the daemon frame it
/// names, and its reply comes back correlated to the API request.
#[test]
fn cancellable_work_requests_forward_and_their_replies_correlate() {
    let mut state = cancellable_state();
    let out = state.api_request_to_legacy(&json!({
        "req": "cancel_turn", "id": 10, "session_id": "s1", "run_id": "run-7"
    }));
    let legacy = legacy_out(&out);
    assert_eq!(legacy["type"], "cancel_turn");
    assert_eq!(legacy["run_id"], "run-7");
    let legacy_id = legacy["id"].as_u64().unwrap();
    let reply = state.legacy_event_to_api(&json!({
        "type": "cancel_turn_result", "id": legacy_id, "run_id": "run-7", "accepted": true
    }));
    assert_eq!(reply.len(), 1);
    assert_eq!(reply[0].reply_to, Some(10));
    assert!(matches!(
        &reply[0].event,
        ApiEvent::CancelTurnResult { run_id, accepted: true, reason: None, .. } if run_id == "run-7"
    ));

    let out = state.api_request_to_legacy(&json!({
        "req": "cancel_tool_call", "id": 11, "session_id": "s1", "call_id": "call-3"
    }));
    let legacy = legacy_out(&out);
    assert_eq!(legacy["type"], "cancel_tool_call");
    assert_eq!(legacy["call_id"], "call-3");
    let legacy_id = legacy["id"].as_u64().unwrap();
    let reply = state.legacy_event_to_api(&json!({
        "type": "tool_call_cancel_result", "id": legacy_id, "call_id": "call-3",
        "accepted": false, "reason": "unknown"
    }));
    assert!(matches!(
        &reply[0].event,
        ApiEvent::ToolCallCancelResult { call_id, accepted: false, reason: Some(reason), .. }
            if call_id == "call-3" && reason == "unknown"
    ));

    let out = state.api_request_to_legacy(&json!({
        "req": "cancel_background_terminal", "id": 12, "session_id": "s1", "call_id": "call-4"
    }));
    let legacy = legacy_out(&out);
    assert_eq!(legacy["type"], "cancel_background_terminal");
    let legacy_id = legacy["id"].as_u64().unwrap();
    let reply = state.legacy_event_to_api(&json!({
        "type": "tool_call_cancel_result", "id": legacy_id, "call_id": "call-4", "accepted": true
    }));
    assert_eq!(reply[0].reply_to, Some(12));

    let out = state.api_request_to_legacy(&json!({
        "req": "list_background_work", "id": 13, "session_id": "s1"
    }));
    let legacy = legacy_out(&out);
    assert_eq!(legacy["type"], "list_background_work");
    assert!(legacy.get("call_id").is_none());
    let legacy_id = legacy["id"].as_u64().unwrap();
    let reply = state.legacy_event_to_api(&json!({
        "type": "background_work_list",
        "id": legacy_id,
        "items": [{
            "call_id": "call-5",
            "task_id": "bg_9",
            "kind": "terminal",
            "command": "sleep 30",
            "cwd": "/tmp",
            "output": "aGk="
        }]
    }));
    assert_eq!(reply[0].reply_to, Some(13));
    match &reply[0].event {
        ApiEvent::BackgroundWorkList { items, .. } => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].call_id, "call-5");
            assert_eq!(items[0].kind, "terminal");
            assert_eq!(items[0].command.as_deref(), Some("sleep 30"));
            assert_eq!(items[0].output.as_deref(), Some("aGk="));
        }
        other => panic!("expected background work list, got {other:?}"),
    }
}

/// The daemon acks `clear` and `rewind` before it decides, so the bridge
/// answers with what became of them, and a refusal leaves the turn running.
#[test]
fn a_history_edit_is_answered_by_its_outcome_and_not_by_the_ack() {
    let mut state = cancellable_state();
    state.observed_turn_active = true;
    for (id, req, outcome, answer) in [
        (20, "clear", json!({"type": "error", "message": "busy"}), "error"),
        (21, "rewind", json!({"type": "error", "message": "busy"}), "error"),
        (22, "clear", json!({"type": "done"}), "ok"),
        (
            23,
            "rewind",
            json!({"type": "history", "session_id": "s1", "messages": []}),
            "ok",
        ),
    ] {
        let out = state.api_request_to_legacy(&json!({"req": req, "id": id, "session_id": "s1", "message_index": 1}));
        let legacy_id = legacy_out(&out)["id"].clone();
        let acked = state.legacy_event_to_api(&json!({"type": "ack", "id": legacy_id}));
        assert!(acked.is_empty(), "{req} answered on the ack: {acked:?}");
        let mut outcome = outcome;
        outcome["id"] = legacy_id;
        let reply = state.legacy_event_to_api(&outcome);
        assert_eq!(reply.len(), 1, "{req}: {reply:?}");
        assert_eq!(reply[0].reply_to, Some(id));
        assert_eq!(serde_json::to_value(&reply[0]).unwrap()["ev"], answer);
        assert!(state.observed_turn_active, "{req} ended the running turn");
    }
}

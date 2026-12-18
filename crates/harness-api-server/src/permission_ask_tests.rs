use super::*;
fn state_with_session() -> BridgeState {
    BridgeState {
        session_id: Some("s1".into()),
        ..Default::default()
    }
}

#[test]
fn a_permission_response_becomes_a_decision_the_daemon_can_record() {
    for (decision, expected) in [
        ("allow", "allow"),
        ("allow_always", "allow_always"),
        // A scoped answer is still an approval; the daemon stores the grant.
        ("allow_path", "allow_path"),
        ("allow_folder", "allow_folder"),
        ("deny", "deny"),
    ] {
        let mut state = state_with_session();
        let outbound = state.api_request_to_legacy(&json!({
            "v": 1,
            "id": 41,
            "req": "permission_response",
            "session_id": "s1",
            "request_id": "req-1",
            "decision": decision
        }));
        let [Outbound::Legacy(legacy)] = &outbound[..] else {
            panic!("{decision} is forwarded to the daemon, got {outbound:?}");
        };
        assert_eq!(legacy["type"], "permission_decision");
        assert_eq!(legacy["request_id"], "req-1");
        assert_eq!(legacy["decision"], expected);
        let legacy_id = legacy["id"].as_u64().expect("legacy id");
        assert!(
            state
                .pending_simple
                .iter()
                .any(|(id, api_id, kind)| *id == legacy_id && *api_id == 41 && *kind == SimpleKind::Ok),
            "the reply waits for the daemon ack, not an assumed success"
        );

        let frames = state.legacy_event_to_api(&json!({"type": "ack", "id": legacy_id}));
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].event, ApiEvent::Ok, "{decision} is acknowledged");
    }
}

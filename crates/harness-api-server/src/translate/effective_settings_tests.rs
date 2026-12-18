//! Tests for the forwarded `get_effective_settings`.

use super::*;

fn state() -> BridgeState {
    BridgeState {
        session_id: Some("s1".into()),
        ..Default::default()
    }
}

fn request(api_id: u64, session_id: &str) -> Value {
    json!({
        "v": 1,
        "id": api_id,
        "req": "get_effective_settings",
        "session_id": session_id,
    })
}

fn only<T: std::fmt::Debug>(mut items: Vec<T>) -> T {
    assert_eq!(items.len(), 1, "expected exactly one item, got {items:?}");
    items.remove(0)
}

fn forwarded(outbound: Vec<Outbound>) -> Value {
    match only(outbound) {
        Outbound::Legacy(value) => value,
        other => panic!("expected a forwarded request, got {other:?}"),
    }
}

#[test]
fn the_daemons_rows_become_the_api_reply_naming_the_session_it_serves() {
    let mut state = state();
    let legacy = forwarded(request_with(
        &mut state,
        &request(44, "s1"),
        44,
        "get_effective_settings",
        true,
    ));
    let frame = only(reply(
        &mut state,
        &json!({
            "type": "effective_settings",
            "id": legacy["id"],
            "settings": [{
                "key": "tools.profile",
                "label": "Tool profile",
                "value": "full",
                "source": "cli",
                "origin": "--tool-profile",
            }],
        }),
    ));
    assert_eq!(frame.reply_to, Some(44));
    match frame.event {
        ApiEvent::EffectiveSettings { session_id, settings } => {
            assert_eq!(session_id, "s1");
            assert_eq!(settings.len(), 1);
            assert_eq!(settings[0].source, horon_agent_harness_api::SettingSource::Cli);
            assert_eq!(settings[0].origin.as_deref(), Some("--tool-profile"));
        }
        other => panic!("expected effective_settings, got {other:?}"),
    }
}

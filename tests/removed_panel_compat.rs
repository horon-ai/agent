//! Removed screen-panel surfaces must fail soft for old peers.
//!
//! The daemon no longer defines the panel and applet state events or requests.
//! Old session logs and old harness clients are still allowed to carry them:
//! stored event data must load, the harness must decode unknown frames, and the
//! bridge must answer a removed request with an error frame instead of a panic.

use horon_agent::protocol::ServerEvent;
use serde_json::json;

#[test]
fn old_history_payload_with_removed_panel_fields_still_loads() {
    let old = json!({
        "type": "history",
        "id": 7,
        "session_id": "s1",
        "messages": [{"role": "user", "content": "hello"}],
        "side_panel": {"focused_page_id": "notes", "pages": []},
        "applets": {"instances": []},
    });
    let decoded: ServerEvent = serde_json::from_value(old).expect("old history must keep loading");
    match decoded {
        ServerEvent::History(history) => assert_eq!(history.messages.len(), 1),
        other => panic!("expected History, got {other:?}"),
    }
}

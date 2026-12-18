//! A record that lost nothing keeps its bytes; one that lost something says so,
//! and an older record still loads.

use horon_agent_session_types::StoredMessage;

#[test]
fn a_record_without_a_loss_encodes_exactly_as_before() {
    // Given a record stored before receipts existed.
    let before = r#"{"id":"m-1","role":"assistant","content":[{"type":"text","text":"hi"}]}"#;
    let message: StoredMessage = serde_json::from_str(before).expect("old record loads");
    // Then the field is absent, not an empty list.
    assert!(message.degradations.is_none());
    // And re-encoding it produces the same bytes, so an untouched session is
    // not rewritten by a build that knows about receipts.
    assert_eq!(serde_json::to_string(&message).expect("encodes"), before);
}

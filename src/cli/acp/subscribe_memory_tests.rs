//! An ACP transport states its protocol memory policy on the subscription.

#[test]
fn subscribe_states_the_acp_protocol_memory_policy() {
    let request = super::lifecycle::subscribe_request(1, None, None, None, false);
    let crate::protocol::Request::Subscribe {
        client_instance_id,
        memory_protocol_mode,
        ..
    } = request
    else {
        panic!("expected Subscribe");
    };
    assert_eq!(client_instance_id.as_deref(), Some("acp"));
    assert_eq!(
        memory_protocol_mode,
        Some(true),
        "an ACP transport must tell an already-running daemon that the session uses protocol memory defaults"
    );
}

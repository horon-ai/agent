// Requests that cancel one tool call or one named turn (plan row 5), and the
// two background-work requests the same wave introduces.

#[test]
fn existing_cancel_keeps_its_bytes_while_cancel_turn_is_new() -> Result<()> {
    // The plain cancel must not gain a field: an older client's frame and the
    // daemon's own encoder both keep this exact shape.
    let plain = serde_json::to_string(&Request::Cancel { id: 1 })?;
    assert_eq!(plain, r#"{"type":"cancel","id":1}"#);

    // The new request is a separate wire name, so a peer that does not know it
    // fails to decode rather than misreading it as a plain cancel.
    let with_target = serde_json::to_string(&Request::CancelTurn {
        id: 1,
        run_id: String::new(),
    })?;
    assert_eq!(with_target, r#"{"type":"cancel_turn","id":1,"run_id":""}"#);
    Ok(())
}

//! A repaired tool call keeps the arguments the model sent and the repairs that
//! were applied, and a record written before those fields existed still loads.

use horon_agent_session_store::*;
use serde_json::{Value, json};

/// The bytes an untouched record has always had: the two repair fields are
/// absent, and so is every other field that is empty.
fn untouched_bytes() -> Value {
    json!({
        "message": {
            "id": "m-1",
            "role": "user",
            "content": [{"type": "text", "text": "hello"}]
        }
    })
}

#[test]
fn a_record_written_before_the_fields_existed_still_loads() {
    // Given the bytes of a session written by an earlier version.
    let earlier = untouched_bytes();
    // When it is read back through the payload the store decodes.
    let payload: MessageAppendedPayload =
        serde_json::from_value(earlier.clone()).expect("an earlier record still decodes");
    // Then the repair fields read as absent, and re-encoding produces the same
    // bytes, because a record that was never repaired omits both fields.
    assert!(payload.message.original_input.is_none());
    assert!(payload.message.arg_repairs.is_none());
    assert_eq!(serde_json::to_value(&payload).unwrap(), earlier);
}

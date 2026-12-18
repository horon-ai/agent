//! Forward compatibility of the minor 22 additions: older frames still
//! decode, and a newer event never fails a client that predates it.

use crate::*;

/// Stored sessions, transcripts, and every event a client knew before minor 22
/// still decode: the new variants only add names, they never narrow one.
#[test]
fn older_event_frames_still_decode_after_the_enum_grew() {
    for legacy in [
        r#"{"v":1,"ev":"ok","reply_to":1}"#,
        r#"{"v":1,"ev":"pong","reply_to":2}"#,
        r#"{"v":1,"ev":"text_delta","reply_to":3,"session_id":"s1","text":"hi","message_id":"m1"}"#,
    ] {
        let frame: ServerFrame = serde_json::from_str(legacy).unwrap_or_else(|error| panic!("{legacy}: {error}"));
        assert_ne!(
            frame.event,
            ApiEvent::Unknown,
            "{legacy} must not collapse into the catch-all"
        );
    }
}

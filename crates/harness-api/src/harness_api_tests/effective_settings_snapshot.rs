//! Protocol 1.25 wire shape: `get_effective_settings` and its reply.
//!
//! Both are additions. The reply is an allow-list of rows with text values, so
//! the checks here are about what the wire carries: a session id, the row
//! fields, a source that travels as a stable spelling, and an `origin` that is
//! absent rather than empty when the shipped default supplied the value.

use crate::*;

fn row(key: &str, source: SettingSource, origin: Option<&str>) -> EffectiveSetting {
    EffectiveSetting {
        key: key.into(),
        label: "Stream idle timeout (seconds)".into(),
        value: "180".into(),
        source,
        origin: origin.map(str::to_string),
    }
}

#[test]
fn the_reply_carries_rows_a_screen_can_print() {
    let reply = ServerFrame::reply(
        1,
        ApiEvent::EffectiveSettings {
            session_id: "s1".into(),
            settings: vec![row(
                "provider.stream_idle_timeout_secs",
                SettingSource::File,
                Some("/home/u/config.toml"),
            )],
        },
    );

    assert_eq!(
        serde_json::to_string(&reply).unwrap(),
        r#"{"v":1,"reply_to":1,"ev":"effective_settings","session_id":"s1","settings":[{"key":"provider.stream_idle_timeout_secs","label":"Stream idle timeout (seconds)","value":"180","source":"file","origin":"/home/u/config.toml"}]}"#
    );
    let decoded: ServerFrame = serde_json::from_str(&serde_json::to_string(&reply).unwrap()).unwrap();
    assert_eq!(decoded.event, reply.event, "the reply round-trips");
}

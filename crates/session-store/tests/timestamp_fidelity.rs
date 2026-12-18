//! Frozen past records: the hashed time field and the event hash may not drift.
//!
//! `content_hash` covers the canonical timestamp text, so any change to how a
//! stored instant is parsed or spelled invalidates every recorded hash. These
//! samples are the exact bytes a session log on this machine already holds; the
//! hash in each line is what the pre-swap writer computed over them.

use horon_agent_session_store::*;
/// Verbatim lines from `crates/harness-api-server/tests/fixtures/history-page-log-500/events.jsonl`,
/// a 500-record log written by the chrono-based writer. The session root carries
/// nested `created_at`/`updated_at` metadata; the two message records carry a
/// nested message timestamp, a parent id and nanosecond event times.
const PAST_RECORDS: &[&str] = &[
    r#"{"content_hash":"ff75a31582fa013906241f32af75445b7679b14dd9098b5564ac0940bb796877","event_id":"d90fd7d1-1892-568b-89e4-12d2f3988a5e","kind":"session_created","origin_id":"4a50bc72-f869-56ca-8708-3451266e78d6","payload":{"branch_root":false,"metadata":{"created_at":"2026-01-01T00:00:00.000000000Z","migration_epoch":0,"model":"gpt-5.1-codex","provider_key":"openai","saved":true,"title":"perf fixture event log perf-events-500","updated_at":"2026-01-01T00:00:00.000000000Z","working_dir":"/tmp/horon-perf-fixture"}},"schema_version":1,"session_id":"perf-events-500","timestamp":"2026-01-01T00:00:00.000000000Z"}"#,
    r#"{"content_hash":"04626efeb743bc4b2f36b9d0e791bfdee6dbe57debfb106023cb2c120c6c1bcc","event_id":"3b287576-2bd7-5590-9abc-402833b91d15","kind":"message_appended","origin_id":"4a50bc72-f869-56ca-8708-3451266e78d6","parent_event_id":"d90fd7d1-1892-568b-89e4-12d2f3988a5e","payload":{"message":{"content":[{"text":"fixture message 1: yankee yankee sierra oscar juliet fixture bravo zulu alpha zulu quebec","type":"text"}],"id":"message_1767225600001_13666762375814655075","role":"user","timestamp":"2026-01-01T00:00:00.001000000Z"}},"schema_version":1,"session_id":"perf-events-500","timestamp":"2026-01-01T00:00:00.001000000Z"}"#,
    r#"{"content_hash":"39b4d9307f91c364de2860a065f8c6826b13fa4f4ca6ab2bc5e39f95b2ebf187","event_id":"afb68e29-2f7f-5f57-9977-f07f207531ad","kind":"message_appended","origin_id":"4a50bc72-f869-56ca-8708-3451266e78d6","parent_event_id":"f431414f-d210-574b-ac22-6ca33b669f8e","payload":{"message":{"content":[{"text":"fixture message 499: bravo mike yankee store log tango delta uniform victor papa golf november","type":"text"}],"id":"message_1767225600499_6549051912535767460","role":"user","timestamp":"2026-01-01T00:00:00.499000000Z"}},"schema_version":1,"session_id":"perf-events-500","timestamp":"2026-01-01T00:00:00.499000000Z"}"#,
];

#[test]
fn past_records_keep_their_hashed_bytes_and_recorded_hash() {
    for line in PAST_RECORDS {
        let envelope: EventEnvelope = serde_json::from_str(line).expect("past record parses");
        // The recorded hash is the whole check: it was computed over the old
        // writer's canonical timestamp text.
        envelope.verify_hash().expect("recorded content_hash still matches");
        // Byte identity covers what the hash cannot: field spelling and order.
        assert_eq!(envelope.canonical_json().expect("canonical json"), *line);
    }
}

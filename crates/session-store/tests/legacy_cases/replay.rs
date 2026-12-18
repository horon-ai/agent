use super::helpers::*;
use horon_agent_session_store::legacy::*;
#[test]
fn journal_replays_new_tail_when_snapshot_contains_stale_prefix() {
    // Given a duplicated snapshot and already-checkpointed journal prefix.
    let home = fixture();
    let mut raw = snapshot();
    raw["messages"].as_array_mut().unwrap().push(msg("two", "assistant"));
    put(&home, "sessions/old.json", &serde_json::to_vec(&raw).unwrap());
    let journal = [
        journal(vec![msg("two", "assistant")], "2020-01-01T00:00:00Z"),
        journal(vec![], "2020-01-01T00:00:00Z"),
        journal(
            vec![msg("three", "user"), msg("four", "assistant")],
            "2020-01-03T00:00:00Z",
        ),
        journal(vec![], "2019-01-01T00:00:00Z"),
    ]
    .join("\n");
    put(&home, "sessions/old.journal.jsonl", journal.as_bytes());
    let before = hashes(&home);
    // When the real public migrator replays it.
    let report = source(&home).migrate(&paths(&home)).unwrap();
    // Then first IDs win, newer-prefix transition makes later metadata apply even with older time.
    assert_eq!(
        view(&home)
            .messages()
            .iter()
            .map(|m| m.message.id.as_str())
            .collect::<Vec<_>>(),
        ["one", "two", "three", "four"]
    );
    assert_eq!(
        view(&home).metadata().updated_at.to_rfc3339(),
        "2019-01-01T00:00:00+00:00"
    );
    assert!(
        report
            .receipt
            .diagnostics
            .iter()
            .any(|d| matches!(d, LegacyDiagnostic::DuplicateMessages { count: 2 }))
    );
    preserved(&home, &before);
}

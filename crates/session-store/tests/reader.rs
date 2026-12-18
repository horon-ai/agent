//! One enumeration rule for canonical logs and preserved legacy snapshots.
use horon_agent_session_store::legacy::LegacySource;
use horon_agent_session_store::reader::{SourceLayout, sources};
use horon_agent_session_store::*;
use serde_json::json;
use std::fs;
use std::os::unix::fs::DirBuilderExt;

mod support;

fn home() -> std::path::PathBuf {
    let home = support::temp_root("reader");
    fs::DirBuilder::new().mode(0o700).create(home.join("sessions")).unwrap();
    home
}

fn legacy_snapshot(home: &std::path::Path, id: &str, text: &str) -> Vec<u8> {
    let raw = serde_json::to_vec(&json!({
        "id": id,
        "created_at": "2020-01-01T00:00:00Z",
        "updated_at": "2020-01-02T00:00:00Z",
        "title": "legacy",
        "messages": [{"id": "m1", "role": "user", "content": [{"type": "text", "text": text}]}],
        "last_pid": null
    }))
    .unwrap();
    fs::write(home.join("sessions").join(format!("{id}.json")), &raw).unwrap();
    raw
}

fn canonical(home: &std::path::Path, id: &str, text: &str) -> SessionId {
    legacy_snapshot(home, id, text);
    let parsed = SessionId::parse(id).unwrap();
    let paths = SessionPaths::new(home.join("sessions"));
    LegacySource::new(home, parsed.clone())
        .unwrap()
        .migrate(&paths)
        .unwrap();
    parsed
}

#[test]
fn enumerates_both_layouts_and_lists_a_migrated_id_once() {
    // Given a canonical session whose preserved snapshot still sits beside its log,
    // and a legacy-only session that was never migrated.
    let home = home();
    canonical(&home, "canonical_session", "canonical body");
    legacy_snapshot(&home, "legacy_session", "legacy body");
    let paths = SessionPaths::new(home.join("sessions"));

    // When the shared reader enumerates the root.
    let found = sources(&paths).unwrap();
    let ids: Vec<&str> = found.iter().map(|s| s.session_id.as_str()).collect();

    // Then each session appears once, canonical first in preference.
    assert_eq!(found.len(), 2, "found {ids:?}");
    assert!(ids.contains(&"canonical_session"));
    assert!(ids.contains(&"legacy_session"));
    let canonical_source = found
        .iter()
        .find(|s| s.session_id.as_str() == "canonical_session")
        .unwrap();
    assert_eq!(canonical_source.layout, SourceLayout::Canonical);
    assert!(
        canonical_source.snapshot.ends_with("canonical_session/events.jsonl"),
        "{:?}",
        canonical_source.snapshot
    );
    let legacy_source = found
        .iter()
        .find(|s| s.session_id.as_str() == "legacy_session")
        .unwrap();
    assert_eq!(legacy_source.layout, SourceLayout::Legacy);
    assert!(legacy_source.journal.is_none());
}

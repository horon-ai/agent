use horon_agent_session_store::catalog;
use horon_agent_session_store::checkpoint::SessionCache;
use horon_agent_session_store::legacy::LegacySource;
use horon_agent_session_store::*;
use horon_agent_time::Timestamp;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("catalog-legacy-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        fs::DirBuilder::new().mode(0o700).create(root.join("sessions")).unwrap();
        println!("FIXTURE {}", root.display());
        Self(root)
    }

    fn paths(&self) -> SessionPaths {
        SessionPaths::new(self.0.join("sessions"))
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
        println!("CLEANED {}", self.0.display());
    }
}

#[test]
fn same_home_migration_keeps_originals_and_updates_recent_summary_and_listing() {
    // Given preserved legacy originals beside the same session's new event directory.
    let home = Home::new();
    let paths = home.paths();
    let id = SessionId::parse("old").unwrap();
    let raw = serde_json::to_vec(&json!({
        "id":"old","created_at":"2020-01-01T00:00:00Z",
        "updated_at":"2020-01-02T00:00:00Z","title":"legacy",
        "saved":true,"save_label":"keep",
        "messages":[{"id":"one","role":"user","content":[{"type":"text","text":"preserve me"}]}]
    }))
    .unwrap();
    let preserved = [
        ("old.json", raw.clone()),
        ("old.json.bak", raw),
        ("old.journal.jsonl", Vec::new()),
        ("notes with spaces.txt", b"preserved sidecar".to_vec()),
    ];
    for (name, bytes) in &preserved {
        fs::write(paths.root().join(name), bytes).unwrap();
        println!("PRESERVED {name} {}", sha256_hex(bytes));
    }
    LegacySource::new(&home.0, id.clone()).unwrap().migrate(&paths).unwrap();
    let original_log = fs::read(paths.events_log(&id).unwrap()).unwrap();
    let cache = SessionCache::new(paths.clone(), ReadProbe::default());
    // When rebuilding recent context and catalog rows after same-HOME migration.
    let recent = cache.recent(&id, None).unwrap();
    assert_eq!(recent.tail.len(), 1);
    assert_eq!(recent.tail[0].message.content_preview(), "preserve me");
    let summary_path = paths.session_dir(&id).unwrap().join("summary.json");
    let summary: Value = serde_json::from_slice(&fs::read(&summary_path).unwrap()).unwrap();
    assert_eq!(summary["value"]["session_id"], json!(id));
    assert_eq!(summary["value"]["head"], json!(recent.head));
    let rows = catalog::list(&paths, ReadProbe::default()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].session_id, id);
    assert_eq!(rows[0].title.as_deref(), Some("legacy"));
    assert!(rows[0].saved);
    assert_eq!(rows[0].save_label.as_deref(), Some("keep"));

    let mut metadata = recent.metadata.clone();
    metadata.title = Some("updated".into());
    let next = EventDraft::new(
        id.clone(),
        EventId::new_v4(),
        Some(recent.head),
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(KnownEventKind::MetadataChanged),
        json!({"metadata":metadata}),
    )
    .seal()
    .unwrap();
    BlockingWriter::open(paths.clone(), id.clone())
        .unwrap()
        .append(&next)
        .unwrap();
    let rows = catalog::list(&paths, ReadProbe::default()).unwrap();
    // Then actual public rows and summary follow new originals without touching old files.
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title.as_deref(), Some("updated"));
    assert_eq!(rows[0].head, next.envelope().event_id);
    assert_eq!(cache.recent(&id, None).unwrap().head, rows[0].head);
    let summary: Value = serde_json::from_slice(&fs::read(summary_path).unwrap()).unwrap();
    assert_eq!(summary["value"]["head"], json!(rows[0].head));
    for (name, bytes) in &preserved {
        assert_eq!(&fs::read(paths.root().join(name)).unwrap(), bytes);
    }
    assert!(
        fs::read(paths.events_log(&id).unwrap())
            .unwrap()
            .starts_with(&original_log)
    );
    println!("SAME_HOME recent=true summary=true listing=true updated_row=true originals_unchanged=true");
}

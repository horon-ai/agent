use horon_agent_session_store::replication::*;
use horon_agent_session_store::*;
use horon_agent_time::Timestamp;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;

#[path = "replication_cases/blobs.rs"]
mod blobs;

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap();
        let path = root.join(format!("replication-{}", uuid::Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        println!("FIXTURE {}", path.display());
        Self(path)
    }
    fn paths(&self) -> SessionPaths {
        SessionPaths::new(self.0.join("sessions"))
    }
    fn bytes(&self) -> Vec<u8> {
        let path = self.paths().events_log(&sid()).unwrap();
        match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => panic!("{e}"),
        }
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
        println!("CLEANED {}", self.0.display());
    }
}
fn sid() -> SessionId {
    SessionId::parse("replica").unwrap()
}
fn eid(n: u128) -> EventId {
    EventId::parse(uuid::Uuid::from_u128(n).to_string()).unwrap()
}
fn seal(n: u128, parent: Option<u128>, kind: &str, payload: Value) -> SealedEvent {
    EventDraft::new(
        sid(),
        eid(n),
        parent.map(eid),
        OriginId::parse(uuid::Uuid::from_u128(999).to_string()).unwrap(),
        Timestamp::UNIX_EPOCH,
        EventKind::parse(kind),
        payload,
    )
    .seal()
    .unwrap()
}
fn root() -> SealedEvent {
    seal(
        1,
        None,
        "session_created",
        json!({"metadata":SessionMetadata::default(),"branch_root":false}),
    )
}
fn unknown(n: u128, parent: u128) -> SealedEvent {
    seal(
        n,
        Some(parent),
        "Future-Event",
        json!({"large":u64::MAX,"real":1.0,"negative":-0.0}),
    )
}
fn seed(home: &Home, events: &[SealedEvent]) {
    let mut writer = BlockingWriter::open(home.paths(), sid()).unwrap();
    for event in events {
        writer.append(event).unwrap();
    }
}
fn request(heads: &[u128]) -> ExportRequest {
    ExportRequest {
        protocol_version: REPLICATION_PROTOCOL_VERSION,
        session_id: sid(),
        heads: heads.iter().copied().map(eid).collect(),
        known_ids: Vec::new(),
        cursor: None,
    }
}

#[test]
fn canonical_bytes_converge_when_reordered_and_retransmitted() {
    // Given independently located homes and exact numeric/unknown event originals.
    let a = Home::new();
    let b = Home::new();
    seed(&a, &[root(), unknown(2, 1), unknown(3, 2)]);
    let original = a.bytes();
    let mut wire = export_events(&a.paths(), &request(&[3])).unwrap();
    assert!(wire.events[1].canonical_json.contains("18446744073709551615"));
    assert!(wire.events[1].canonical_json.contains("-0.0"));
    wire.events.reverse();
    // When importing reordered records twice and exporting in the opposite direction.
    import_events(&b.paths(), &wire).unwrap();
    let before = b.bytes();
    import_events(&b.paths(), &wire).unwrap();
    let back = export_events(&b.paths(), &request(&[3])).unwrap();
    import_events(&a.paths(), &back).unwrap();
    // Then both original logs and the opaque canonical records are unchanged.
    assert_eq!(original, a.bytes());
    assert_eq!(original, b.bytes());
    assert_eq!(before, b.bytes());
    assert_eq!(back.events, wire.events.into_iter().rev().collect::<Vec<_>>());
    assert_eq!(
        EventGraph::open(&b.paths(), &sid())
            .unwrap()
            .replay(None)
            .unwrap_err()
            .code,
        StoreErrorCode::UnsupportedEventKind
    );
    println!("ORIGINAL_SHA256 {}", sha256_hex(&original));
}

/// The branch a person works on is host-local, so an import has to be told it.
#[test]
fn an_import_continues_the_branch_the_exporter_selected() {
    let archived = |n: u128| {
        seal(
            n,
            Some(1),
            "archive_changed",
            json!({"archived": n == 3, "reason": "test"}),
        )
    };
    let a = Home::new();
    seed(&a, &[root(), archived(2), archived(3)]);
    let wire = export_events(&a.paths(), &request(&[])).unwrap();
    let exported = wire.heads.iter().cloned().collect();

    let b = Home::new();
    assert_eq!(
        import_events(&b.paths(), &wire).unwrap_err().code,
        StoreErrorCode::ConflictHeads
    );
    assert!(selection::adopt(&b.paths(), &sid(), &exported, &eid(3)).unwrap());
    let graph = EventGraph::open(&b.paths(), &sid()).unwrap();
    let view = selection::replay(&b.paths(), &sid(), &graph).unwrap();
    assert_eq!(view.head(), &eid(3));
    assert!(view.archive().unwrap().archived);

    // A home with work of its own keeps it, and the conflict stays reported.
    let c = Home::new();
    seed(&c, &[root(), archived(4)]);
    assert!(import_events(&c.paths(), &wire).is_err());
    assert!(!selection::adopt(&c.paths(), &sid(), &exported, &eid(3)).unwrap());
    assert_eq!(selection::selected(&c.paths(), &sid()).unwrap(), None);
    // Until a person chooses.
    selection::select(&c.paths(), &sid(), &eid(3)).unwrap();
    assert_eq!(selection::selected(&c.paths(), &sid()).unwrap(), Some(eid(3)));
    assert!(selection::select(&c.paths(), &sid(), &eid(9)).is_err());
}

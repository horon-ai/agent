//! Task 10: replication, head selection, and cursor-history API surface.
//!
//! These drive the same `api_request_to_legacy` boundary a real bridge uses,
//! with a real on-disk session store under an isolated HOME. The two-HOME
//! process/SDK surface lives in `tests/session_replication.rs`.

use super::*;
use horon_agent_harness_api::replication::REPLICATION_PROTOCOL_VERSION;
use horon_agent_session_store as store;
use horon_agent_session_types::StoredMessage;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

struct ScopedHome {
    path: PathBuf,
    previous: Option<OsString>,
    _guard: MutexGuard<'static, ()>,
}

fn home_lock() -> MutexGuard<'static, ()> {
    crate::translate::horon_agent_home_test_lock()
}

impl ScopedHome {
    fn new(label: &str) -> Self {
        let guard = home_lock();
        let previous = std::env::var_os("HORON_HOME");
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("horon-api-replication-{label}-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create isolated HORON_HOME");
        unsafe { std::env::set_var("HORON_HOME", &path) };
        Self {
            path,
            previous,
            _guard: guard,
        }
    }

    fn sessions(&self) -> store::SessionPaths {
        store::SessionPaths::new(self.path.join("sessions"))
    }
}

impl Drop for ScopedHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("HORON_HOME", value) },
            None => unsafe { std::env::remove_var("HORON_HOME") },
        }
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn text_message(id: &str, role: &str, text: &str) -> StoredMessage {
    serde_json::from_value(json!({
        "id": id,
        "role": role,
        "content": [{"type": "text", "text": text}]
    }))
    .expect("valid stored message")
}

struct Seeded {
    id: store::SessionId,
    head: store::EventId,
}

fn seed_session(paths: &store::SessionPaths, id: &str, messages: usize) -> Seeded {
    let texts: Vec<_> = (0..messages).map(|index| format!("message {index}")).collect();
    seed_texts(paths, id, &texts)
}

/// A session of alternating user and assistant messages with these texts.
fn seed_texts(paths: &store::SessionPaths, id: &str, texts: &[String]) -> Seeded {
    let sid = store::SessionId::parse(id).unwrap();
    let timestamp = store::SessionMetadata::default().created_at;
    let mut writer = store::BlockingWriter::open(paths.clone(), sid.clone()).unwrap();
    let root = store::EventDraft::new(
        sid.clone(),
        store::EventId::new_v4(),
        None,
        store::OriginId::new_v4(),
        timestamp,
        store::EventKind::new(store::KnownEventKind::SessionCreated),
        json!(store::SessionCreatedPayload {
            branch_root: false,
            reset_provenance: None,
            metadata: store::SessionMetadata::default(),
        }),
    )
    .seal()
    .unwrap();
    writer.append(&root).unwrap();
    let mut parent = root.envelope().event_id.clone();
    for (index, text) in texts.iter().enumerate() {
        let role = if index % 2 == 0 { "user" } else { "assistant" };
        let event = store::EventDraft::new(
            sid.clone(),
            store::EventId::new_v4(),
            Some(parent.clone()),
            store::OriginId::new_v4(),
            timestamp,
            store::EventKind::new(store::KnownEventKind::MessageAppended),
            json!(store::MessageAppendedPayload {
                message: text_message(&format!("m{index}"), role, text),
            }),
        )
        .seal()
        .unwrap();
        writer.append(&event).unwrap();
        parent = event.envelope().event_id.clone();
    }
    Seeded { id: sid, head: parent }
}

fn request(value: Value) -> ApiEvent {
    let mut state = BridgeState::default();
    let outbound = state.api_request_to_legacy(&value);
    assert_eq!(outbound.len(), 1, "expected one reply, got {outbound:?}");
    match outbound.into_iter().next().unwrap() {
        Outbound::Reply(frame) | Outbound::Serialized { frame, .. } => frame.event,
        other => panic!("expected API reply, got {other:?}"),
    }
}

fn error_of(event: ApiEvent) -> (ErrorCode, Option<horon_agent_harness_api::StoreErrorDetail>) {
    match event {
        ApiEvent::Error { code, details, .. } => (code, details),
        other => panic!("expected an error frame, got {other:?}"),
    }
}

fn page_of(event: ApiEvent) -> horon_agent_harness_api::SessionEventPage {
    match event {
        ApiEvent::SessionEventPage {
            session_id,
            heads,
            events,
            next_cursor,
            blob_refs,
            record_refs,
        } => horon_agent_harness_api::SessionEventPage {
            session_id,
            heads,
            events,
            next_cursor,
            blob_refs,
            record_refs,
        },
        other => panic!("expected session_event_page, got {other:?}"),
    }
}

fn import_of(event: ApiEvent) -> horon_agent_harness_api::SessionImportResult {
    match event {
        ApiEvent::SessionImportResult {
            session_id,
            accepted_ids,
            heads,
            retry_cursor,
            conflict_heads,
        } => horon_agent_harness_api::SessionImportResult {
            session_id,
            accepted_ids,
            heads,
            retry_cursor,
            conflict_heads,
        },
        other => panic!("expected session_import_result, got {other:?}"),
    }
}

#[test]
fn export_import_roundtrip_is_idempotent_and_preserves_canonical_bytes() {
    let source_home = ScopedHome::new("export-source");
    let seeded = seed_session(&source_home.sessions(), "repl_roundtrip", 4);
    let id = seeded.id.as_str();

    let page = page_of(request(json!({
        "req":"export_session_events","id":1,"session_id":id,
        "protocol_version":REPLICATION_PROTOCOL_VERSION
    })));
    assert_eq!(page.heads, vec![seeded.head.as_str().to_string()]);
    assert_eq!(page.events.len(), 5);
    assert!(page.next_cursor.is_none());
    let canonical: Vec<_> = page
        .events
        .iter()
        .map(|event| (event.event_id.clone(), event.canonical_json.clone()))
        .collect();

    let destination = scratch_dir("roundtrip-destination");
    let _scratch = ScratchGuard(destination.clone());
    let destination_paths = store::SessionPaths::new(destination.join("sessions"));
    let import_request = json!({
        "req":"import_session_events","id":2,"session_id":id,
        "protocol_version":REPLICATION_PROTOCOL_VERSION,
        "heads":page.heads,"events":page.events,
        "blob_refs":page.blob_refs,"record_refs":page.record_refs
    });
    let mut state = BridgeState::default();
    let previous = std::env::var_os("HORON_HOME");
    unsafe { std::env::set_var("HORON_HOME", &destination) };
    let outbound = state.api_request_to_legacy(&import_request);
    match previous {
        Some(value) => unsafe { std::env::set_var("HORON_HOME", value) },
        None => unsafe { std::env::remove_var("HORON_HOME") },
    }
    assert_eq!(outbound.len(), 1);
    let imported = match outbound.into_iter().next().unwrap() {
        Outbound::Reply(frame) | Outbound::Serialized { frame, .. } => import_of(frame.event),
        other => panic!("expected reply, got {other:?}"),
    };
    assert_eq!(imported.session_id, id);
    assert_eq!(imported.accepted_ids.len(), 5);
    assert_eq!(imported.heads, vec![seeded.head.as_str().to_string()]);

    let destination_page = store::replication::export_events(
        &destination_paths,
        &store::replication::ExportRequest {
            protocol_version: 1,
            session_id: seeded.id.clone(),
            heads: Vec::new(),
            known_ids: Vec::new(),
            cursor: None,
        },
    )
    .unwrap();
    let destination_canonical: Vec<_> = destination_page
        .events
        .iter()
        .map(|event| (event.event_id.as_str().to_owned(), event.canonical_json.clone()))
        .collect();
    assert_eq!(destination_canonical, canonical);
    assert_eq!(destination_page.events[0].canonical_json, page.events[0].canonical_json);

    let mut state = BridgeState::default();
    unsafe { std::env::set_var("HORON_HOME", &destination) };
    let outbound = state.api_request_to_legacy(&json!({
        "req":"import_session_events","id":3,"session_id":id,
        "protocol_version":REPLICATION_PROTOCOL_VERSION,
        "heads":page.heads,"events":page.events,
        "blob_refs":page.blob_refs,"record_refs":page.record_refs
    }));
    unsafe { std::env::remove_var("HORON_HOME") };
    let again = match outbound.into_iter().next().unwrap() {
        Outbound::Reply(frame) | Outbound::Serialized { frame, .. } => import_of(frame.event),
        other => panic!("expected reply, got {other:?}"),
    };
    assert_eq!(again.accepted_ids, imported.accepted_ids);
    let after = store::replication::export_events(
        &destination_paths,
        &store::replication::ExportRequest {
            protocol_version: 1,
            session_id: seeded.id.clone(),
            heads: Vec::new(),
            known_ids: Vec::new(),
            cursor: None,
        },
    )
    .unwrap();
    assert_eq!(after.events.len(), destination_page.events.len());
}

#[test]
fn import_conflict_and_invalid_cursor_carry_store_details() {
    let home = ScopedHome::new("conflict");
    let seeded = seed_session(&home.sessions(), "repl_conflict", 1);
    let id = seeded.id.as_str();

    let invalid = request(json!({
        "req":"export_session_events","id":1,"session_id":id,"cursor":"not-a-cursor"
    }));
    let (code, details) = error_of(invalid);
    assert_eq!(code, ErrorCode::InvalidRequest);
    assert_eq!(details.unwrap().store_code, "invalid_cursor");

    let page = page_of(request(json!({
        "req":"export_session_events","id":2,"session_id":id
    })));
    let mut forged = page.events[1].clone();
    let mut value: Value = serde_json::from_str(&forged.canonical_json).unwrap();
    value["payload"]["message"]["content"][0]["text"] = json!("forged text");
    forged.canonical_json = store::canonical_json(&value).unwrap();
    forged.content_hash = store::sha256_hex(b"different-hash");
    let conflict = request(json!({
        "req":"import_session_events","id":3,"session_id":id,
        "events":[page.events[0].clone(), forged]
    }));
    let (code, details) = error_of(conflict);
    assert_eq!(code, ErrorCode::InvalidRequest);
    assert_eq!(details.unwrap().store_code, "hash_conflict");
}

#[test]
fn a_peek_reads_the_tail_of_a_session_that_nobody_attached() {
    let home = ScopedHome::new("peek");
    let injected = "<system-reminder>\n# Session Context\n</system-reminder>";
    let texts = ["question", "answer", injected].map(str::to_owned);
    let seeded = seed_texts(&home.sessions(), "session_peek", &texts);
    let peek = json!({"id": 1, "req": "peek_session", "session_id": seeded.id.as_str(), "limit": 2});
    let ApiEvent::History { messages, .. } = request(peek) else {
        panic!("a peek answers with history");
    };
    let texts: Vec<_> = messages.iter().map(|message| message.content.as_str()).collect();
    assert_eq!(texts, ["question", "answer"]);
}

fn _unused(_: &Path) {}

fn scratch_dir(label: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("horon-api-replication-{label}-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&path).expect("create scratch home");
    path
}

struct ScratchGuard(PathBuf);

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

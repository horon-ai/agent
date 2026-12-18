use super::*;
use crate::message::{ContentBlock, Role};
use crate::session::{SessionEventJob, StoredMessage};
use store::replication::{REPLICATION_PROTOCOL_VERSION, SessionEventPage};

#[path = "session_replication_import_tests.rs"]
mod imports;
#[path = "session_replication_job_tests.rs"]
mod jobs;
#[path = "session_replication_runtime_tests.rs"]
mod runtime;

struct Home {
    _guard: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
    directory: tempfile::TempDir,
}
impl Home {
    fn new() -> Self {
        let guard = crate::storage::lock_test_env();
        let directory = tempfile::tempdir().unwrap();
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", directory.path());
        Self {
            _guard: guard,
            previous,
            directory,
        }
    }
    fn paths(&self) -> store::SessionPaths {
        store::SessionPaths::new(self.directory.path().canonicalize().unwrap().join("sessions"))
    }

    fn snapshot(&self, phase: &str) -> std::io::Result<()> {
        let Some(root) = std::env::var_os("TASK9_PROOF_DIR") else {
            return Ok(());
        };
        let destination = std::path::PathBuf::from(root).join(format!("{phase}-{}", uuid::Uuid::new_v4()));
        fn copy(source: &std::path::Path, destination: &std::path::Path) -> std::io::Result<()> {
            crate::storage::create_store_dir(destination, false)?;
            for entry in std::fs::read_dir(source)? {
                let entry = entry?;
                let target = destination.join(entry.file_name());
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    copy(&entry.path(), &target)?;
                } else if kind.is_file() {
                    std::fs::copy(entry.path(), &target)?;
                    horon_agent_platform::fs::set_file_permissions_owner_only(&target)?;
                } else {
                    return Err(std::io::Error::other("fixture evidence contains a non-regular entry"));
                }
            }
            Ok(())
        }
        copy(self.directory.path(), &destination)?;
        println!("TASK9_FIXTURE {}", destination.display());
        Ok(())
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        if let Err(error) = self.snapshot("final") {
            eprintln!("TASK9_EVIDENCE_ERROR {error}");
        }
        match &self.previous {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

fn text(value: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: value.into(),
        cache_control: None,
    }]
}
fn seed(id: &str) -> Session {
    let mut session = Session::create_with_id(id.into(), None, None);
    session.provider_key = Some("openai".into());
    session.model = Some("local-model".into());
    session.route_api_method = Some("openai-api".into());
    session.add_message(Role::User, text("original"));
    session.save().unwrap();
    session
}
fn page(session: &Session, parent: Option<store::EventId>, value: &str) -> SessionEventPage {
    let event = store::EventDraft::new(
        store::SessionId::parse(&session.id).unwrap(),
        store::EventId::new_v4(),
        parent,
        store::OriginId::new_v4(),
        horon_agent_time::Timestamp::UNIX_EPOCH,
        store::EventKind::new(store::KnownEventKind::MessageAppended),
        serde_json::json!({"message": StoredMessage { original_input: None, arg_repairs: None,
        degradations: None,
            turn_start: false,
            id: uuid::Uuid::new_v4().to_string(), role: Role::User, content: text(value),
            display_role: None, timestamp: None, tool_duration_ms: None, token_usage: None,
        }}),
    )
    .seal()
    .unwrap();
    SessionEventPage {
        protocol_version: REPLICATION_PROTOCOL_VERSION,
        session_id: store::SessionId::parse(&session.id).unwrap(),
        heads: vec![event.envelope().event_id.clone()],
        events: vec![event.envelope().canonical_record().unwrap()],
        next_cursor: None,
        blob_refs: vec![],
        record_refs: vec![],
    }
}
fn successor(session: &Session, value: &str) -> SessionEventPage {
    page(
        session,
        Some(store::EventId::parse(session.selected_event_head().unwrap()).unwrap()),
        value,
    )
}
fn error_code(error: &anyhow::Error) -> store::StoreErrorCode {
    error.downcast_ref::<store::StoreError>().unwrap().code
}

#[test]
fn session_replication_idle_reuses_writer_and_refreshes_tail_without_duplicate_originals() {
    // Given a live actor that still owns the actual filesystem lock.
    let home = Home::new();
    let mut session = seed("replica_idle");
    let wire = successor(&session, "remote suffix");
    let original = std::fs::read(session.event_log_path().unwrap()).unwrap();
    assert_eq!(
        store::replication::import_events(&home.paths(), &wire)
            .unwrap_err()
            .code,
        store::StoreErrorCode::Busy
    );
    let before = session.event_generation().unwrap();
    // When the same actor imports and then receives an identical retransmission.
    session.import_replica(wire.clone(), None).unwrap();
    let changed = session.event_generation().unwrap();
    let imported = std::fs::read(session.event_log_path().unwrap()).unwrap();
    session.import_replica(wire, None).unwrap();
    // Then one original was added, the actor identity stayed, and both readers see it.
    assert_eq!(before.incarnation, changed.incarnation);
    assert!(changed.generation > before.generation);
    assert_eq!(session.event_generation().unwrap(), changed);
    assert_eq!(std::fs::read(session.event_log_path().unwrap()).unwrap(), imported);
    assert!(imported.starts_with(&original));
    assert_eq!(
        session.active_context().last().unwrap().content_preview(),
        "remote suffix"
    );
    assert_eq!(Session::load(&session.id).unwrap().active_context().len(), 2);
}

#[test]
fn session_replication_divergence_preserves_both_heads_and_requires_selection() {
    // Given a remote child of the old head and a newer local child.
    let home = Home::new();
    let mut session = seed("replica_branches");
    let remote = successor(&session, "remote branch");
    session.add_message(Role::User, text("local branch"));
    session.save().unwrap();
    let local_head = session.selected_event_head().unwrap();
    let before = session.event_generation().unwrap();
    // When import commits a divergent head.
    let error = session.import_replica(remote.clone(), None).unwrap_err();
    // Then conflict details describe preserved originals and old jobs are invalidated.
    let error = error.downcast_ref::<store::StoreError>().unwrap();
    assert_eq!(error.code, store::StoreErrorCode::ConflictHeads);
    assert_eq!(error.details.accepted_ids, vec![remote.events[0].event_id.as_str()]);
    assert_eq!(error.details.conflict_heads.len(), 2);
    assert_ne!(session.event_generation().unwrap(), before);
    assert!(session.ensure_event_current().is_err());
    session.select_event_head(&local_head).unwrap();
    assert_eq!(
        session.active_context().last().unwrap().content_preview(),
        "local branch"
    );
    let graph = store::EventGraph::open(&home.paths(), &remote.session_id).unwrap();
    assert_eq!(graph.heads().len(), 2);
}

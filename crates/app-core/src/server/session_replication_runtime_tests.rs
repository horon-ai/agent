use super::*;

#[tokio::test]
async fn session_replication_remote_pid_cwd_epoch_and_head_never_activate_runtime() {
    // Given a valid remote root with a current-PID spoof in inert provenance.
    let home = Home::new();
    let id = store::SessionId::parse("replica_foreign").unwrap();
    let metadata = store::SessionMetadata {
        working_dir: Some(home.directory.path().display().to_string()),
        migration_epoch: u64::MAX,
        legacy_extensions: std::collections::BTreeMap::from([
            ("status".into(), serde_json::json!("active")),
            ("last_pid".into(), serde_json::json!(std::process::id())),
        ]),
        ..Default::default()
    };
    let event = store::EventDraft::new(
        id.clone(),
        store::EventId::new_v4(),
        None,
        store::OriginId::new_v4(),
        horon_agent_time::Timestamp::UNIX_EPOCH,
        store::EventKind::new(store::KnownEventKind::SessionCreated),
        serde_json::json!({"metadata": metadata, "branch_root": false}),
    )
    .seal()
    .unwrap();
    let wire = SessionEventPage {
        protocol_version: REPLICATION_PROTOCOL_VERSION,
        session_id: id.clone(),
        heads: vec![store::EventId::new_v4()],
        events: vec![event.envelope().canonical_record().unwrap()],
        next_cursor: None,
        blob_refs: vec![],
        record_refs: vec![],
    };
    let sessions = Arc::new(RwLock::new(HashMap::new()));
    // When an unowned session imports through the real internal server adapter.
    import_session_events(&sessions, wire, None).await.unwrap();
    // Then neither the remote metadata nor its advertised head grants ownership.
    assert!(sessions.read().await.is_empty());
    assert!(!crate::storage::active_session_ids().contains(&id.as_str().to_owned()));
    assert!(!home.directory.path().join("session_leases").exists());
    let loaded = Session::load(id.as_str()).unwrap();
    assert_eq!(loaded.status, crate::session::SessionStatus::Closed);
    assert_eq!(loaded.last_pid, None);
    assert_eq!(loaded.working_dir, None);
    assert_eq!(loaded.migration_epoch, 0);
    assert_eq!(
        loaded.selected_event_head().as_deref(),
        Some(event.envelope().event_id.as_str())
    );
    let graph = store::EventGraph::open(&home.paths(), &id).unwrap();
    assert_eq!(graph.replay(None).unwrap().metadata().migration_epoch, u64::MAX);
}

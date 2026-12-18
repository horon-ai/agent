use horon_agent_message_types::{ContentBlock, Role};
use horon_agent_session_store::*;
use horon_agent_session_types::StoredMessage;
use horon_agent_time::Timestamp;
use std::fs;
mod support;

fn fixture() -> (SessionPaths, SessionId) {
    (
        SessionPaths::new(support::temp_root("cache")),
        SessionId::parse("cache").unwrap(),
    )
}

fn created(id: &SessionId) -> SealedEvent {
    EventDraft::new(
        id.clone(),
        EventId::new_v4(),
        None,
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(KnownEventKind::SessionCreated),
        serde_json::json!({"metadata": SessionMetadata::default(), "branch_root": false}),
    )
    .seal()
    .unwrap()
}
fn appended(parent: &SealedEvent, text: &str) -> SealedEvent {
    EventDraft::new(
        parent.envelope().session_id.clone(),
        EventId::new_v4(),
        Some(parent.envelope().event_id.clone()),
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(KnownEventKind::MessageAppended),
        serde_json::json!({"message": StoredMessage { original_input: None, arg_repairs: None,
        degradations: None,
            turn_start: false,
            id: uuid::Uuid::new_v4().to_string(), role: Role::User,
            content: vec![ContentBlock::Text { text: text.into(), cache_control: None }],
            display_role: None, timestamp: None, tool_duration_ms: None, token_usage: None,
        }}),
    )
    .seal()
    .unwrap()
}

fn metadata_changed(parent: &SealedEvent) -> SealedEvent {
    EventDraft::new(
        parent.envelope().session_id.clone(),
        EventId::new_v4(),
        Some(parent.envelope().event_id.clone()),
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(KnownEventKind::MetadataChanged),
        serde_json::json!({"metadata": SessionMetadata::default()}),
    )
    .seal()
    .unwrap()
}

fn publication_count(probe: &ReadProbe, path: &std::path::Path) -> usize {
    probe
        .publications()
        .unwrap()
        .iter()
        .filter(|receipt| receipt.path == path)
        .count()
}

#[test]
fn batched_commit_publishes_derived_state_once_and_keeps_every_original() {
    // Given a cache-enabled owner and a commit shaped like a save: appended
    // messages followed by the metadata record every save ends with.
    let (paths, id) = fixture();
    let root = created(&id);
    let mut writer = BlockingWriter::open(paths.clone(), id.clone()).unwrap();
    writer.enable_cache(ReadProbe::default());
    writer.append(&root).unwrap();
    let first = appended(&root, "first");
    let second = appended(&first, "second");
    let metadata = metadata_changed(&second);
    let log_path = paths.events_log(&id).unwrap();
    let prefix = fs::read(&log_path).unwrap();
    let probe = ReadProbe::default();
    writer.enable_cache(probe.clone());
    // When the whole commit runs as one synchronous batch and rebuilds once.
    writer
        .batched(|writer| -> std::result::Result<(), StoreError> {
            writer.append(&first)?;
            writer.append(&second)?;
            writer.append(&metadata)?;
            writer.rebuild_cache(None)?;
            Ok(())
        })
        .unwrap();
    // Then every original is durable and each appended byte only extends the prefix.
    let log = fs::read(&log_path).unwrap();
    assert!(
        log.starts_with(&prefix),
        "the durable prefix must stay byte-identical across a batched commit"
    );
    assert_eq!(full_scan(&paths, &id).unwrap().events.len(), 4);
    // And the derived state was published once for the whole batch.
    let checkpoint = paths.session_dir(&id).unwrap().join("checkpoint.json");
    assert_eq!(
        publication_count(&probe, &checkpoint),
        1,
        "one commit must publish its checkpoint once, not once per event"
    );
    assert_eq!(
        publication_count(&probe, &paths.root().join(".catalog.index.jsonl")),
        1,
        "one commit must publish its listing row once, not once per event"
    );
    assert!(writer.cache_warning().is_none(), "{:?}", writer.cache_warning());
    assert!(!paths.root().join(".catalog.dirty/cache").exists());
    drop(writer);
    // And the published listing names the committed head.
    assert_eq!(
        catalog::list(&paths, ReadProbe::default()).unwrap()[0].head,
        metadata.envelope().event_id
    );
}

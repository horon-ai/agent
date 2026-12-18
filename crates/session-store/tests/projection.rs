use horon_agent_message_types::{ContentBlock, Role};
use horon_agent_session_store::*;
use horon_agent_session_types::{RenderedMessage, StoredMessage};
use horon_agent_time::Timestamp;
use serde_json::{Value, json};
// allow: SIZE_OK - one explicitly assigned integration target owns the shared
// sealed-event fixtures and all graph/durable replay acceptance scenarios.

mod support;

fn id(n: u128) -> EventId {
    EventId::parse(uuid::Uuid::from_u128(n).to_string()).unwrap()
}

fn event(n: u128, parent: Option<u128>, body: (KnownEventKind, Value)) -> EventEnvelope {
    EventDraft::new(
        SessionId::parse("projection").unwrap(),
        id(n),
        parent.map(id),
        OriginId::parse(uuid::Uuid::from_u128(999).to_string()).unwrap(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(body.0),
        body.1,
    )
    .seal()
    .unwrap()
    .envelope()
    .clone()
}

fn root() -> EventEnvelope {
    event(
        1,
        None,
        (
            KnownEventKind::SessionCreated,
            json!({
                "metadata": SessionMetadata::default(), "branch_root": false
            }),
        ),
    )
}

fn message(text: &str) -> StoredMessage {
    StoredMessage {
        original_input: None,
        arg_repairs: None,
        degradations: None,
        turn_start: false,
        id: format!("legacy-{text}"),
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: text.into(),
            cache_control: None,
        }],
        display_role: None,
        timestamp: None,
        tool_duration_ms: None,
        token_usage: None,
    }
}

fn append(n: u128, parent: u128, text: &str) -> EventEnvelope {
    event(
        n,
        Some(parent),
        (
            KnownEventKind::MessageAppended,
            json!({
                "message": message(text)
            }),
        ),
    )
}

fn graph(events: &[EventEnvelope]) -> Result<EventGraph, StoreError> {
    EventGraph::from_events(&SessionId::parse("projection").unwrap(), events)
}

#[test]
fn graph_refuses_corruption_when_hash_version_parent_session_or_cycle_is_invalid() {
    // Given independently malformed graph classes.
    let mut corrupt = append(2, 1, "text");
    corrupt.content_hash = "0".repeat(64);
    assert_eq!(
        graph(&[root(), corrupt]).unwrap_err().code,
        StoreErrorCode::HashConflict
    );
    let mut future = root();
    future.schema_version = 2;
    assert_eq!(graph(&[future]).unwrap_err().code, StoreErrorCode::UnsupportedVersion);
    let mut foreign = append(2, 1, "text");
    foreign.session_id = SessionId::parse("foreign").unwrap();
    foreign.content_hash = foreign.content_hash_of().unwrap();
    // When validating, then identity and dependency errors remain distinct.
    assert_eq!(
        graph(&[root(), foreign]).unwrap_err().code,
        StoreErrorCode::InvalidReference
    );
    assert_eq!(
        graph(&[root(), append(2, 99, "text")]).unwrap_err().code,
        StoreErrorCode::MissingDependency
    );
    assert_eq!(
        graph(&[root(), append(2, 3, "a"), append(3, 2, "b")]).unwrap_err().code,
        StoreErrorCode::CyclicHistory
    );
    assert_eq!(
        graph(&[root(), append(2, 1, "a"), append(2, 1, "b")]).unwrap_err().code,
        StoreErrorCode::HashConflict
    );
}

fn rendered(role: &str, stored_index: Option<usize>) -> RenderedMessage {
    RenderedMessage {
        role: role.into(),
        stored_index,
        stored_id: None,
        response_stats: None,
        content: String::new(),
        tool_calls: vec![],
        tool_data: None,
    }
}

fn compact_payload(source: u128, covered: u128, kept: u128, digest: String) -> CompactedPayload {
    CompactedPayload {
        summary_text: "summary".into(),
        source_head_id: Some(id(source)),
        covered_through_event_id: id(covered),
        first_kept_event_id: Some(id(kept)),
        source_prefix_digest: digest,
        prior_compaction_id: None,
        provider: "openai".into(),
        model: "model".into(),
        route: "responses".into(),
        settings_digest: "a".repeat(64),
        generation: 0,
        input_tokens: None,
        output_tokens: None,
        outcome: CompactionOutcome::Summary,
        native_window: vec![],
        restoration: None,
    }
}

#[test]
fn compaction_is_bound_to_exact_prefix_when_a_new_tail_is_appended() {
    // Given a source and a later legal message tail.
    let records = vec![root(), append(2, 1, "old"), append(3, 2, "latest")];
    let source = graph(&records).unwrap();
    let digest = source.prefix_digest(&id(3), &id(2), None).unwrap();
    let payload = compact_payload(3, 2, 3, digest);
    let mut events = records;
    events.push(append(4, 3, "new tail"));
    events.push(event(5, Some(4), (KnownEventKind::Compacted, json!(payload))));
    // When replaying a completed compaction after the tail.
    let projection = graph(&events).unwrap().replay(None).unwrap();
    // Then original conversation stays complete and active tail starts at the recorded boundary.
    assert_eq!(projection.messages().len(), 3);
    assert_eq!(projection.active_messages().len(), 2);
    assert_eq!(projection.compaction().unwrap().0, id(5));
}

#[test]
fn durable_reopen_reset_fork_and_blob_replay_preserve_original_bytes() {
    // Given a real writer, a large blob, revisions, and a divergent ancestor append.
    let fixture = support::temp_root("projection-surface");
    let paths = SessionPaths::new(fixture.clone());
    let session = SessionId::parse("projection").unwrap();
    let large = EventDraft::new(
        session.clone(),
        id(3),
        Some(id(2)),
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(KnownEventKind::AuxiliaryRecorded),
        json!({"aux_kind":"legacy","schema_version":1,"value":"x".repeat(MAX_RECORD_BYTES)}),
    )
    .seal()
    .unwrap();
    let records = vec![
        SealedEvent::Inline(root()),
        SealedEvent::Inline(append(2, 1, "before")),
        large.clone(),
        SealedEvent::Inline(event(
            4,
            Some(3),
            (
                KnownEventKind::MessageRevised,
                json!({
                    "target_event_id":id(2),"replacement":message("after")
                }),
            ),
        )),
    ];
    {
        let mut writer = BlockingWriter::open(paths.clone(), session.clone()).unwrap();
        for record in &records {
            writer.append(record).unwrap();
        }
    }
    let log = paths.events_log(&session).unwrap();
    let original_bytes = std::fs::read(&log).unwrap();
    let original_hash = sha256_hex(&original_bytes);
    let blob_ref = large.envelope().payload_ref.as_ref().unwrap();
    let blob_path = paths.blob_file(&session, &blob_ref.sha256).unwrap();
    let blob_bytes = std::fs::read(&blob_path).unwrap();
    let before = EventGraph::open(&paths, &session).unwrap();
    let projection = before.replay(None).unwrap();
    assert_eq!(projection.messages()[0].message.content_preview(), "after");
    let point = projection.rewind_point(&[rendered("user", Some(0))], 1).unwrap();
    let mut local = LocalHead::default();
    assert_eq!(local.rewind(&before, &point).unwrap(), 0);
    assert_eq!(
        before.replay(local.selected()).unwrap().messages()[0]
            .message
            .content_preview(),
        "before"
    );
    assert_eq!(local.undo(&before, 1).unwrap(), 0);
    assert_eq!(local.selected(), Some(&id(4)));
    let fork_request = ForkRequest {
        session_id: SessionId::parse("independent").unwrap(),
        origin_id: OriginId::new_v4(),
        timestamp: Timestamp::UNIX_EPOCH,
    };
    let forked = projection.fork(&fork_request).unwrap();
    // When performing real durable branch/reset/fork writes and reopening everything.
    {
        let mut writer = BlockingWriter::open(paths.clone(), session.clone()).unwrap();
        writer.append(&SealedEvent::Inline(append(5, 2, "branch"))).unwrap();
        writer
            .append(
                &before
                    .clear(
                        None,
                        &EventStamp {
                            event_id: id(6),
                            origin_id: OriginId::new_v4(),
                            timestamp: Timestamp::UNIX_EPOCH,
                        },
                    )
                    .unwrap(),
            )
            .unwrap();
    }
    {
        let mut writer = BlockingWriter::open(paths.clone(), fork_request.session_id.clone()).unwrap();
        for record in &forked {
            writer.append(record).unwrap();
        }
    }
    let reopened = EventGraph::open(&paths, &session).unwrap();
    let copy = EventGraph::open(&paths, &fork_request.session_id).unwrap();
    // Then every original byte/hash and blob survives; only append-only suffixes differ.
    assert_eq!(reopened.replay(None).unwrap_err().code, StoreErrorCode::ConflictHeads);
    assert!(reopened.replay(Some(&id(6))).unwrap().messages().is_empty());
    assert_eq!(
        reopened.replay(Some(&id(4))).unwrap().messages()[0]
            .message
            .content_preview(),
        "after"
    );
    assert_eq!(reopened.replay(Some(&id(5))).unwrap().messages().len(), 2);
    assert_eq!(
        copy.replay(None).unwrap().messages()[0].message.content_preview(),
        "after"
    );
    let after = std::fs::read(&log).unwrap();
    assert_eq!(&after[..original_bytes.len()], original_bytes.as_slice());
    assert_eq!(sha256_hex(&after[..original_bytes.len()]), original_hash);
    assert_eq!(std::fs::read(&blob_path).unwrap(), blob_bytes);
    for original in &records {
        let retained = reopened.event(&original.envelope().event_id).unwrap();
        assert_eq!(
            retained.canonical_json().unwrap(),
            original.envelope().canonical_json().unwrap()
        );
        retained.verify_hash().unwrap();
    }
    std::fs::write(fixture.join("original-prefix.jsonl"), &original_bytes).unwrap();
    let receipt = json!({"original_log_sha256":original_hash, "original_prefix_bytes":original_bytes.len(),
        "after_log_sha256":sha256_hex(&after), "blob_sha256":sha256_hex(&blob_bytes),
        "source_heads":reopened.heads(),"fork_session":fork_request.session_id,
        "all_originals_unchanged":true,"real_writer_reopen":true});
    std::fs::write(
        fixture.join("invariance-receipt.json"),
        serde_json::to_vec_pretty(&receipt).unwrap(),
    )
    .unwrap();
    println!("DURABLE_RECEIPT={}", fixture.display());
}

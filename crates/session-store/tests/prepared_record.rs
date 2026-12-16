use horon_agent_session_store::{
    AppendOutcome, BlockingWriter, EventDraft, EventId, EventKind, KnownEventKind, OriginId, PreparedRecord, SessionId,
    SessionMetadata, SessionPaths,
};
use horon_agent_time::Timestamp;
use serde_json::json;

mod support;

#[test]
fn prepared_and_ordinary_append_publish_identical_record_bytes() -> Result<(), Box<dyn std::error::Error>> {
    let root = support::temp_root("horon-prepared-record");
    let regular = SessionPaths::new(root.join("regular"));
    let prepared = SessionPaths::new(root.join("prepared"));
    let id = SessionId::parse("prepared_probe")?;
    let event = EventDraft::new(
        id.clone(),
        EventId::new_v4(),
        None,
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(KnownEventKind::SessionCreated),
        json!({"branch_root":false, "metadata":SessionMetadata::default()}),
    )
    .seal()?;
    let mut regular_writer = BlockingWriter::open(regular.clone(), id.clone())?;
    let mut prepared_writer = BlockingWriter::open(prepared.clone(), id.clone())?;

    assert_eq!(regular_writer.append(&event)?, AppendOutcome::Committed);
    let record = PreparedRecord::new(&event)?;
    let expected = record.as_bytes().to_vec();
    assert_eq!(prepared_writer.append_prepared(record)?, AppendOutcome::Committed);
    assert_eq!(std::fs::read(regular.events_log(&id)?)?, expected);
    assert_eq!(std::fs::read(prepared.events_log(&id)?)?, expected);

    let retry = PreparedRecord::new(&event)?;
    assert_eq!(prepared_writer.append_prepared(retry)?, AppendOutcome::AlreadyDurable);
    assert_eq!(std::fs::read(prepared.events_log(&id)?)?, expected);
    drop((regular_writer, prepared_writer));
    std::fs::remove_dir_all(root)?;
    Ok(())
}

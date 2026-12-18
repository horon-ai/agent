//! Crash windows around derived publications.
//!
//! Only originals and the dirty marker are flushed. These tests reproduce the
//! window that leaves behind: a lost rename, a marker removal that never reached
//! the disk, a listing row that a originals-only append left stale, and a cache
//! file truncated by a crash. In every case the reader must rebuild from the
//! originals instead of trusting the derived bytes.

use horon_agent_message_types::{ContentBlock, Role};
use horon_agent_session_store::checkpoint::SessionCache;
use horon_agent_session_store::*;
use horon_agent_session_types::StoredMessage;
use horon_agent_time::Timestamp;
use std::fs;
mod support;

fn fixture() -> (SessionPaths, SessionId) {
    (
        SessionPaths::new(support::temp_root("durability")),
        SessionId::parse("durable").unwrap(),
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
            id: uuid::Uuid::new_v4().to_string(),
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: text.into(),
                cache_control: None,
            }],
            display_role: None,
            timestamp: None,
            tool_duration_ms: None,
            token_usage: None,
        }}),
    )
    .seal()
    .unwrap()
}

/// A session whose derived cache is warm and whose listing row is current.
fn seeded() -> (SessionPaths, SessionId, SealedEvent) {
    let (paths, id) = fixture();
    let root = created(&id);
    let message = appended(&root, "retained user intent");
    let mut writer = BlockingWriter::open(paths.clone(), id.clone()).unwrap();
    writer.enable_cache(ReadProbe::default());
    writer.append(&root).unwrap();
    writer.append(&message).unwrap();
    assert!(writer.cache_warning().is_none(), "{:?}", writer.cache_warning());
    (paths, id, message)
}

fn original_bytes(probe: &ReadProbe, paths: &SessionPaths, id: &SessionId) -> usize {
    probe
        .receipts()
        .unwrap()
        .iter()
        .filter(|r| r.path == paths.events_log(id).unwrap())
        .map(|r| r.bytes)
        .sum()
}

#[test]
fn lost_cache_rename_rebuilds_on_load() {
    // Given a warm cache and the checkpoint bytes the previous head published.
    let (paths, id, head) = seeded();
    let checkpoint = paths.session_dir(&id).unwrap().join("checkpoint.json");
    let previous = fs::read(&checkpoint).unwrap();
    let log_before = fs::read(paths.events_log(&id).unwrap()).unwrap();
    let next = appended(&head, "published after the crash window");
    // When the checkpoint rename is not durable - the name resolves to the new
    // file during publication, but the old bytes are what survived the crash.
    let stale = previous.clone();
    let target = checkpoint.clone();
    let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let observed = std::sync::Arc::clone(&armed);
    let mut writer = BlockingWriter::with_hook(
        paths.clone(),
        id.clone(),
        Box::new(move |point| {
            if observed.load(std::sync::atomic::Ordering::SeqCst)
                && point == IoPoint::CacheRenamed
                && fs::read(&target).ok().as_deref() != Some(stale.as_slice())
            {
                observed.store(false, std::sync::atomic::Ordering::SeqCst);
                fs::write(&target, &stale)?;
            }
            Ok(())
        }),
    )
    .unwrap();
    writer.enable_cache(ReadProbe::default());
    assert_eq!(writer.append(&next).unwrap(), AppendOutcome::Committed);
    assert!(
        !armed.load(std::sync::atomic::Ordering::SeqCst),
        "the checkpoint rename must have been observed"
    );
    drop(writer);
    // Then the log holds the new original while the derived file still names the
    // previous head, which is exactly what an unsynchronized rename can leave.
    assert!(fs::read(paths.events_log(&id).unwrap()).unwrap().len() > log_before.len());
    assert_eq!(fs::read(&checkpoint).unwrap(), previous);
    // When the session is loaded through the cache.
    let probe = ReadProbe::default();
    let context = SessionCache::new(paths.clone(), probe.clone())
        .recent(&id, None)
        .unwrap();
    // Then the stale stamp forces a rebuild from the originals, not a stale hit.
    assert_eq!(context.head, next.envelope().event_id);
    assert!(
        original_bytes(&probe, &paths, &id) > 0,
        "the rebuild must read the original log"
    );
    assert_ne!(
        fs::read(&checkpoint).unwrap(),
        previous,
        "the load must republish the checkpoint for the current head"
    );
    assert!(
        SessionCache::new(paths.clone(), ReadProbe::default())
            .recent(&id, None)
            .is_ok()
    );
}

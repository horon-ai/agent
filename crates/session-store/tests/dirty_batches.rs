use horon_agent_message_types::{ContentBlock, Role};
use horon_agent_session_store::*;
use horon_agent_session_types::StoredMessage;
use horon_agent_time::Timestamp;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

mod support;

type Observations = Arc<Mutex<Vec<IoPoint>>>;

fn fixture(
    failure: Option<IoPoint>,
) -> (
    SessionPaths,
    SessionId,
    BlockingWriter,
    SealedEvent,
    Observations,
    Arc<AtomicBool>,
) {
    let paths = SessionPaths::new(support::temp_root("dirty-batch"));
    let id = SessionId::parse("cache").unwrap();
    let points: Observations = Arc::default();
    let observed = Arc::clone(&points);
    let armed = Arc::new(AtomicBool::new(false));
    let fail = Arc::clone(&armed);
    let mut writer = BlockingWriter::with_hook(
        paths.clone(),
        id.clone(),
        Box::new(move |point| {
            observed.lock().unwrap().push(point);
            if Some(point) == failure && fail.swap(false, Ordering::SeqCst) {
                return Err(std::io::Error::from_raw_os_error(28));
            }
            Ok(())
        }),
    )
    .unwrap();
    writer.enable_cache(ReadProbe::default());
    let root = EventDraft::new(
        id.clone(),
        EventId::new_v4(),
        None,
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(KnownEventKind::SessionCreated),
        serde_json::json!({"metadata": SessionMetadata::default(), "branch_root": false}),
    )
    .seal()
    .unwrap();
    writer.append(&root).unwrap();
    points.lock().unwrap().clear();
    (paths, id, writer, root, points, armed)
}

fn message(parent: &SealedEvent) -> SealedEvent {
    message_after(&parent.envelope().session_id, parent.envelope().event_id.clone())
}

fn message_after(session: &SessionId, parent: EventId) -> SealedEvent {
    EventDraft::new(
        session.clone(),
        EventId::new_v4(),
        Some(parent),
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(KnownEventKind::MessageAppended),
        serde_json::json!({"message": StoredMessage { original_input: None, arg_repairs: None,
        degradations: None,
            turn_start: false,
            id: uuid::Uuid::new_v4().to_string(), role: Role::User,
            content: vec![ContentBlock::Text { text: "retained".into(), cache_control: None }],
            display_role: None, timestamp: None, tool_duration_ms: None, token_usage: None,
        }}),
    )
    .seal()
    .unwrap()
}

#[test]
fn an_empty_marker_left_by_a_crash_repairs_the_next_listing() {
    // Given a session whose event log and listing row already exist.
    let (paths, id, mut writer, root, _points, _) = fixture(None);
    let prefix = fs::read(paths.events_log(&id).unwrap()).unwrap();
    let marker = paths.root().join(".catalog.dirty/cache");
    let next = message(&root);
    // When one save commits its log line and its empty marker, then the process
    // dies before the listing row is published: the batch publishes derived
    // state only after its last original, and nothing runs that publication.
    writer
        .batched(|writer| -> Result<(), StoreError> {
            writer.append(&next)?;
            Ok(())
        })
        .unwrap();
    let log = fs::read(paths.events_log(&id).unwrap()).unwrap();
    let marker_len = fs::metadata(&marker).unwrap().len();
    println!(
        "CRASH_WINDOW marker_exists={} marker_bytes={marker_len} log_before={} log_after={}",
        marker.is_file(),
        prefix.len(),
        log.len()
    );
    // Then the durable log grew, the marker carries no bytes, and the row is
    // still the previous one.
    assert!(log.starts_with(&prefix));
    assert!(marker.is_file(), "the crash left its marker behind");
    assert_eq!(marker_len, 0, "the marker carries no bytes");
    drop(writer);
    // When the next listing runs against that state.
    let probe = ReadProbe::default();
    let rows = catalog::list(&paths, probe.clone()).unwrap();
    println!("LISTING rows={} head={}", rows.len(), rows[0].head.as_str());
    // Then the marker is what makes it repair the row from the originals.
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].head, next.envelope().event_id);
    let log_path = paths.events_log(&id).unwrap();
    assert!(
        probe.receipts().unwrap().iter().any(|receipt| receipt.path == log_path),
        "the repair must read the original log"
    );
    assert!(!marker.exists(), "the repair clears the marker");
    let index = fs::read_to_string(paths.root().join(".catalog.index.jsonl")).unwrap();
    assert!(index.contains(next.envelope().event_id.as_str()));
    fs::remove_dir_all(paths.root()).unwrap();
}

/// A session whose listing row and checkpoint are current at one message, then
/// one more save whose original and marker reached the disk while nothing
/// derived was published: the window a crash leaves behind.
fn crash_window() -> (SessionPaths, SessionId, SealedEvent, SealedEvent) {
    let (paths, id, mut writer, root, _points, _) = fixture(None);
    let first = message(&root);
    writer
        .batched(|writer| -> Result<(), StoreError> {
            writer.append(&first)?;
            writer.rebuild_cache(None)
        })
        .unwrap();
    let second = message(&first);
    writer.batched(|writer| writer.append(&second).map(|_| ())).unwrap();
    drop(writer);
    (paths, id, first, second)
}

/// The listing and the context a reader gets must both end at `head`.
fn assert_readers_serve(paths: &SessionPaths, id: &SessionId, head: &EventId, messages: usize, case: &str) {
    let rows = catalog::list(paths, ReadProbe::default()).unwrap();
    assert_eq!(rows.len(), 1, "{case}");
    assert_eq!(&rows[0].head, head, "{case}: the listing stopped at a stale head");
    let tail = checkpoint::SessionCache::new(paths.clone(), ReadProbe::default())
        .tail_view(id, None)
        .unwrap();
    assert_eq!(tail.messages.len(), messages, "{case}: the context lost a message");
}

#[test]
fn a_marker_lost_to_power_loss_never_serves_a_stale_listing_or_context() {
    // The marker is not flushed, so a power loss may drop its entry or the
    // whole marker directory. The original log was flushed before the save
    // returned, so the readers must still reach the second message through
    // the stamp check alone.
    for lose in ["nothing", "the marker", "the marker directory"] {
        let (paths, id, _first, second) = crash_window();
        let dirty = paths.root().join(".catalog.dirty");
        match lose {
            "the marker" => fs::remove_file(dirty.join("cache")).unwrap(),
            "the marker directory" => fs::remove_dir_all(&dirty).unwrap(),
            _ => {}
        }
        assert_readers_serve(&paths, &id, &second.envelope().event_id, 2, lose);
        // A later save works on the repaired store, marker directory or not.
        let mut writer = BlockingWriter::with_hook(paths.clone(), id.clone(), Box::new(|_| Ok(()))).unwrap();
        writer.enable_cache(ReadProbe::default());
        let third = message(&second);
        writer.append(&third).unwrap();
        drop(writer);
        assert_readers_serve(&paths, &id, &third.envelope().event_id, 3, lose);
        fs::remove_dir_all(paths.root()).unwrap();
    }
}

#[test]
fn a_session_someone_else_is_writing_is_listed_at_its_newest_record() {
    // Given an owner whose last save has not published its listing row yet.
    let (paths, id, mut writer, root, _points, _) = fixture(None);
    let next = message(&root);
    writer.batched(|writer| writer.append(&next).map(|_| ())).unwrap();
    let marker = paths.root().join(".catalog.dirty/cache");
    assert!(marker.is_file());
    // When the sessions are listed while the owner still holds its lock.
    let rows = catalog::list(&paths, ReadProbe::default()).unwrap();
    // Then the row is the newest record, and nothing was cleared for the owner.
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].head, next.envelope().event_id);
    assert_eq!(
        catalog::row(&paths, &id, ReadProbe::default()).unwrap().head,
        next.envelope().event_id
    );
    assert!(marker.is_file(), "the owner still has to publish its files");
    // The owner goes on undisturbed.
    writer.rebuild_cache(None).unwrap();
    assert!(!marker.exists());
    drop(writer);
    assert_readers_serve(&paths, &id, &next.envelope().event_id, 1, "after the owner closed");
    fs::remove_dir_all(paths.root()).unwrap();
}

#[test]
fn a_session_without_a_complete_record_does_not_hide_the_others() {
    for point in [IoPoint::LogWrite, IoPoint::LogBodyWritten] {
        // Given one listed session and one whose first record never completed.
        let (paths, _id, writer, root, _points, _) = fixture(None);
        drop(writer);
        let unborn = SessionId::parse("unborn").unwrap();
        let mut failing = BlockingWriter::with_hook(
            paths.clone(),
            unborn.clone(),
            Box::new(move |seen| match seen == point {
                true => Err(std::io::Error::from_raw_os_error(28)),
                false => Ok(()),
            }),
        )
        .unwrap();
        let first = EventDraft::new(
            unborn.clone(),
            EventId::new_v4(),
            None,
            OriginId::new_v4(),
            Timestamp::UNIX_EPOCH,
            EventKind::new(KnownEventKind::SessionCreated),
            serde_json::json!({"metadata": SessionMetadata::default(), "branch_root": false}),
        )
        .seal()
        .unwrap();
        assert!(failing.append(&first).is_err());
        assert!(paths.events_log(&unborn).unwrap().is_file());
        let heads = || -> Vec<EventId> {
            let rows = catalog::list(&paths, ReadProbe::default()).unwrap();
            rows.into_iter().map(|row| row.head).collect()
        };
        // Then the listing shows the other one, before and after the owner is gone.
        assert_eq!(heads(), [root.envelope().event_id.clone()], "{point:?}, owned");
        drop(failing);
        assert_eq!(heads(), [root.envelope().event_id.clone()], "{point:?}, abandoned");
        fs::remove_dir_all(paths.root()).unwrap();
    }
}

#[test]
fn a_listing_waits_for_the_row_another_process_is_writing() {
    let (paths, _id, writer, root, _points, _) = fixture(None);
    drop(writer);
    let holder = fs::OpenOptions::new()
        .write(true)
        .open(paths.root().join(".catalog.lock"))
        .unwrap();
    holder.lock().unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        drop(holder);
    });
    let rows = catalog::list(&paths, ReadProbe::default()).unwrap();
    release.join().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].head, root.envelope().event_id);
    fs::remove_dir_all(paths.root()).unwrap();
}

const CRASH_CHILD_ROOT: &str = "HORON_AGENT_STORE_TEST_CRASH_ROOT";

/// Child half of the kill test: one save writes its original, then the process
/// dies inside the batch before its log flush or any derived publication.
#[test]
fn crash_child_dies_inside_a_save() {
    let Ok(root) = std::env::var(CRASH_CHILD_ROOT) else {
        return;
    };
    let paths = SessionPaths::new(root);
    let id = SessionId::parse("cache").unwrap();
    let mut writer = BlockingWriter::with_hook(paths.clone(), id.clone(), Box::new(|_| Ok(()))).unwrap();
    writer.enable_cache(ReadProbe::default());
    let last = full_scan(&paths, &id).unwrap().events.last().unwrap().event_id.clone();
    let next = message_after(&id, last);
    let _ = writer.batched(|writer| -> Result<(), StoreError> {
        writer.append(&next)?;
        std::process::abort()
    });
}

#[test]
fn a_writer_killed_inside_a_save_leaves_originals_the_next_reader_serves() {
    for lose_marker in [false, true] {
        let (paths, id, mut writer, root, _points, _) = fixture(None);
        let first = message(&root);
        writer
            .batched(|writer| -> Result<(), StoreError> {
                writer.append(&first)?;
                writer.rebuild_cache(None)
            })
            .unwrap();
        drop(writer);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash_child_dies_inside_a_save",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CRASH_CHILD_ROOT, paths.root())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(!status.success(), "the child must die inside its save");
        if lose_marker {
            fs::remove_dir_all(paths.root().join(".catalog.dirty")).unwrap();
        }
        let events = full_scan(&paths, &id).unwrap().events;
        assert_eq!(events.len(), 3, "the killed save's original stays in the log");
        let case = if lose_marker { "killed, marker lost" } else { "killed" };
        assert_readers_serve(&paths, &id, &events[2].event_id, 2, case);
        fs::remove_dir_all(paths.root()).unwrap();
    }
}

#[path = "support/forked_copy.rs"]
mod forked_copy;

use super::*;

#[test]
fn session_replication_invalid_cold_import_never_recovers_originals_first() {
    use std::io::Write;
    // Given a damaged tail owned by no actor and a malformed incoming page.
    let home = Home::new();
    let session = seed("replica_invalid_cold");
    let path = session.event_log_path().unwrap();
    let mut wire = successor(&session, "invalid remote");
    wire.events[0].content_hash = "0".repeat(64);
    drop(session);
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"{incomplete-original").unwrap();
    file.sync_all().unwrap();
    drop(file);
    let original = std::fs::read(&path).unwrap();
    std::fs::write(home.directory.path().join("before-invalid-import.jsonl"), &original).unwrap();
    // When the passive import rejects that page.
    let result = Session::import_replica_for_id(wire, None);
    home.snapshot("invalid-cold-import").unwrap();
    // Then validation precedes even recovery, preserving the damaged original bytes.
    assert!(result.is_err());
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn session_replication_partial_prefix_retry_preserves_acknowledged_ids() {
    // Given two new records and failure at the second real log synchronization.
    let home = Home::new();
    let remaining = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&remaining);
    let mut session = Session::create_with_id("replica_prefix".into(), None, None);
    session
        .set_event_io_hook(Box::new(move |point| {
            if point == store::IoPoint::LogDataSync
                && counter.try_update(
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                    |n| n.checked_sub(1),
                ) == Ok(1)
            {
                return Err(std::io::Error::other("second import record sync failure"));
            }
            Ok(())
        }))
        .unwrap();
    session.add_message(Role::User, text("original"));
    session.save().unwrap();
    let mut wire = successor(&session, "first imported");
    let acknowledged = wire.events[0].event_id.clone();
    let tail = page(&session, Some(acknowledged.clone()), "second imported");
    wire.events.extend(tail.events);
    wire.heads = tail.heads;
    remaining.store(2, std::sync::atomic::Ordering::SeqCst);
    // When only the first record is acknowledged and the same page is resumed.
    let error = session.import_replica(wire.clone(), None).unwrap_err();
    let error = error.downcast_ref::<store::StoreError>().unwrap();
    assert_eq!(error.details.accepted_ids, vec![acknowledged.as_str()]);
    let cursor = error.details.retry_cursor.clone().unwrap();
    println!("TASK9_PARTIAL_DETAIL {}", error.wire_detail());
    home.snapshot("partial-prefix").unwrap();
    session.import_replica(wire, Some(cursor)).unwrap();
    // Then retry adds no duplicate and the previously uncertain record is usable.
    assert_eq!(session.history_messages().unwrap().len(), 3);
    session.ensure_event_current().unwrap();
}

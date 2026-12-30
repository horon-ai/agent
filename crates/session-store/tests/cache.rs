use horon_agent_message_types::{ContentBlock, Role};
use horon_agent_session_store::checkpoint::SessionCache;
use horon_agent_session_store::*;
use horon_agent_session_types::StoredMessage;
use std::fs;
// allow: SIZE_OK - this assigned single integration target owns the shared
// filesystem fixtures and its self-executing crash-process handshake.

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

fn seeded() -> (SessionPaths, SessionId, SealedEvent) {
    let (paths, id) = fixture();
    let root = created(&id);
    let message = appended(&root, "retained user intent");
    let mut writer = BlockingWriter::open(paths.clone(), id.clone()).unwrap();
    writer.enable_cache(ReadProbe::default());
    writer.append(&root).unwrap();
    writer.append(&message).unwrap();
    assert!(writer.cache_warning().is_none(), "{:?}", writer.cache_warning());
    fs::copy(
        paths.events_log(&id).unwrap(),
        paths.session_dir(&id).unwrap().join(".initial-events.raw"),
    )
    .unwrap();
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
fn cache_loss_corruption_and_truncation_rebuild_once_without_original_changes() {
    // Given each independent disposable cache.
    for name in [
        "checkpoint.json",
        "sparse-index.jsonl",
        "summary.json",
        ".catalog.index.jsonl",
    ] {
        for mode in 0..3 {
            let (paths, id, _) = seeded();
            let log = paths.events_log(&id).unwrap();
            let before = fs::read(&log).unwrap();
            let file = if name.starts_with('.') {
                paths.root().join(name)
            } else {
                paths.session_dir(&id).unwrap().join(name)
            };
            // When deleting, corrupting or truncating only derived data.
            match mode {
                0 => fs::remove_file(&file).unwrap(),
                1 => fs::write(&file, b"{broken}\n").unwrap(),
                2 => {
                    fs::OpenOptions::new()
                        .write(true)
                        .open(&file)
                        .unwrap()
                        .set_len(3)
                        .unwrap();
                }
                _ => unreachable!(),
            }
            let probe = ReadProbe::default();
            let cache = SessionCache::new(paths.clone(), probe.clone());
            assert_eq!(catalog::list(&paths, probe.clone()).unwrap().len(), 1);
            cache.recent(&id, None).unwrap();
            let cold = original_bytes(&probe, &paths, &id);
            // Then the next call is warm and originals are byte-identical.
            cache.recent(&id, None).unwrap();
            assert_eq!(original_bytes(&probe, &paths, &id), cold);
            assert_eq!(fs::read(&log).unwrap(), before);
            assert!(file.is_file());
            println!(
                "REBUILD {name} mode={mode} original={} cold_bytes={cold}",
                sha256_hex(&before)
            );
        }
    }
}

#[test]
fn cache_failure_keeps_durable_original_and_dirty_retry() {
    // Given each actual cache publication stage.
    for point in [
        IoPoint::CacheStaged,
        IoPoint::CacheRenamed,
        IoPoint::CatalogWrite,
        IoPoint::CatalogPublished,
        IoPoint::DirtyRemoved,
    ] {
        let (paths, id) = fixture();
        let event = created(&id);
        let mut armed = true;
        let mut writer = BlockingWriter::with_hook(
            paths.clone(),
            id.clone(),
            Box::new(move |p| {
                if armed && p == point {
                    armed = false;
                    return Err(std::io::Error::from_raw_os_error(28));
                }
                Ok(())
            }),
        )
        .unwrap();
        writer.enable_cache(ReadProbe::default());
        // When cache publication fails after original durability.
        assert_eq!(writer.append(&event).unwrap(), AppendOutcome::Committed);
        // Then the warning does not turn the original into a failed/duplicate message.
        assert!(writer.cache_warning().is_some(), "{point:?}");
        assert!(paths.root().join(".catalog.dirty/cache").is_file());
        assert_eq!(writer.append(&event).unwrap(), AppendOutcome::AlreadyDurable);
        assert!(writer.cache_warning().is_none(), "{point:?}");
        assert_eq!(full_scan(&paths, &id).unwrap().events.len(), 1);
        println!("CACHE_FAILURE {point:?} root={}", paths.root().display());
    }
}

#[test]
fn cache_symlink_collisions_never_overwrite_their_targets() {
    use std::os::unix::fs::symlink;
    // Given each cache name replaced with a link inside the owned fixture.
    for name in [
        "checkpoint.json",
        "summary.json",
        "sparse-index.jsonl",
        ".catalog.index.jsonl",
    ] {
        let (paths, id, previous) = seeded();
        let dir = paths.session_dir(&id).unwrap();
        let path = if name.starts_with('.') {
            paths.root().join(name)
        } else {
            dir.join(name)
        };
        let saved = dir.join(format!(".preserved-{}", name.trim_start_matches('.')));
        fs::rename(&path, &saved).unwrap();
        let before = fs::read(&saved).unwrap();
        symlink(&saved, &path).unwrap();
        let mut writer = BlockingWriter::open(paths.clone(), id.clone()).unwrap();
        writer.enable_cache(ReadProbe::default());
        let next = appended(&previous, "committed despite cache collision");
        // When the durable writer encounters the unsafe derived destination.
        assert_eq!(writer.append(&next).unwrap(), AppendOutcome::Committed);
        // Then only a cache warning is returned; no symlink target is followed.
        assert!(writer.cache_warning().is_some());
        assert_eq!(fs::read(saved).unwrap(), before);
        assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
        assert_eq!(full_scan(&paths, &id).unwrap().events.last().unwrap(), next.envelope());
        println!(
            "COLLISION {name} root={} target_hash={}",
            paths.root().display(),
            sha256_hex(&before)
        );
    }
}

#[test]
fn repeated_appends_advance_cache_without_re_reading_original_log() {
    let (paths, id) = fixture();
    let probe = ReadProbe::default();
    let mut writer = BlockingWriter::open(paths.clone(), id.clone()).unwrap();
    writer.enable_cache(probe.clone());

    let root = created(&id);
    let m1 = appended(&root, "first turn");
    let m2 = appended(&m1, "second turn");
    let m3 = appended(&m2, "third turn");

    writer.append(&root).unwrap();
    writer.append(&m1).unwrap();
    let reads_after_first = original_bytes(&probe, &paths, &id);
    writer.append(&m2).unwrap();
    writer.append(&m3).unwrap();
    assert!(writer.cache_warning().is_none(), "{:?}", writer.cache_warning());
    assert_eq!(
        original_bytes(&probe, &paths, &id),
        reads_after_first,
        "subsequent appends must advance from the published checkpoint without re-reading events.jsonl"
    );

    let read_probe = ReadProbe::default();
    let view = SessionCache::new(paths.clone(), read_probe.clone())
        .recent(&id, None)
        .unwrap();
    assert_eq!(original_bytes(&read_probe, &paths, &id), 0);
    let texts: Vec<&str> = view
        .tail
        .iter()
        .filter_map(|msg| match msg.message.content.first() {
            Some(ContentBlock::Text { text, .. }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["first turn", "second turn", "third turn"]);
}

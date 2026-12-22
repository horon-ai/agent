use horon_agent_session_store::*;
use horon_agent_time::Timestamp;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
// allow: SIZE_OK - the assigned scope permits one integration file; its process
// entrypoint and crash-handshake tests must share this self-executing test binary.

mod support;

fn fixture() -> (SessionPaths, SessionId) {
    (
        SessionPaths::new(support::temp_root("writer")),
        SessionId::parse("durable").unwrap(),
    )
}
fn event(parent: Option<EventId>, size: usize) -> SealedEvent {
    let kind = if parent.is_none() {
        KnownEventKind::SessionCreated
    } else {
        KnownEventKind::AuxiliaryRecorded
    };
    let payload = if parent.is_none() {
        serde_json::json!(SessionCreatedPayload {
            branch_root: false,
            reset_provenance: None,
            metadata: SessionMetadata::default()
        })
    } else {
        serde_json::json!({"aux_kind":"legacy","schema_version":1,"value":"x".repeat(size)})
    };
    EventDraft::new(
        SessionId::parse("durable").unwrap(),
        EventId::new_v4(),
        parent,
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(kind),
        payload,
    )
    .seal()
    .unwrap()
}
fn fail_once(point: IoPoint) -> IoHook {
    let mut armed = true;
    Box::new(move |seen| {
        if armed && seen == point {
            armed = false;
            return Err(std::io::Error::from_raw_os_error(28));
        }
        Ok(())
    })
}
fn seeded() -> (SessionPaths, SessionId, SealedEvent) {
    let (paths, id) = fixture();
    let first = event(None, 0);
    BlockingWriter::open(paths.clone(), id.clone())
        .unwrap()
        .append(&first)
        .unwrap();
    (paths, id, first)
}

#[test]
fn acknowledged_record_survives_reopen() {
    // Given a reserved ID; when acknowledged; then exactly that record survives.
    let (paths, id, first) = seeded();
    assert_eq!(full_scan(&paths, &id).unwrap().events, vec![first.envelope().clone()]);
    assert!(paths.root().join(".catalog.dirty/durable").is_file());
}
#[test]
fn retry_is_idempotent_and_conflicting_identity_is_rejected() {
    // Given committed bytes; when same ID is retried or changed; then no duplicate or overwrite occurs.
    let (paths, id, first) = seeded();
    let before = fs::read(paths.events_log(&id).unwrap()).unwrap();
    let mut writer = BlockingWriter::open(paths.clone(), id.clone()).unwrap();
    assert_eq!(writer.append(&first).unwrap(), AppendOutcome::AlreadyDurable);
    let mut other = first.envelope().clone();
    other.timestamp = Timestamp::from_timestamp(1, 0).unwrap();
    other.content_hash = other.content_hash_of().unwrap();
    assert_eq!(
        writer.append(&SealedEvent::Inline(other)).unwrap_err().code,
        StoreErrorCode::HashConflict
    );
    assert_eq!(fs::read(paths.events_log(&id).unwrap()).unwrap(), before);
}
#[test]
fn injected_commit_failures_never_ack_and_retry_same_bytes() {
    // Given actual filesystem operations; when each durability stage fails; then retry commits once.
    // The marker is created before the originals and never flushed, so its
    // create is the only marker stage a failure can hit.
    let points = [
        IoPoint::DirtyCreated,
        IoPoint::LogWrite,
        IoPoint::LogBodyWritten,
        IoPoint::LogDataSync,
        IoPoint::LogFileSync,
        IoPoint::LogDirectorySync,
        IoPoint::LogPublished,
    ];
    for point in points {
        let (paths, id) = fixture();
        let first = event(None, 0);
        let mut writer = BlockingWriter::with_hook(paths.clone(), id.clone(), fail_once(point)).unwrap();
        assert!(writer.append(&first).is_err(), "{point:?} falsely acknowledged");
        writer.append(&first).unwrap();
        assert_eq!(
            fs::read(paths.events_log(&id).unwrap()).unwrap(),
            encode_record_line(first.envelope()).unwrap()
        );
        println!(
            "RECEIPT {point:?} error/no-ACK -> same-id retry exactly once root={} canonical={}",
            paths.root().display(),
            sha256_hex(&encode_record_line(first.envelope()).unwrap())
        );
    }
}
#[test]
fn blob_failure_does_not_publish_a_reference() {
    // Given a valid prefix; when blob publication fails; then the prefix remains unchanged.
    for point in [
        IoPoint::BlobWrite,
        IoPoint::BlobFileSync,
        IoPoint::BlobVerified,
        IoPoint::BlobRenamed,
        IoPoint::BlobDirectorySync,
        IoPoint::BlobPublished,
    ] {
        let (paths, id, first) = seeded();
        let next = event(Some(first.envelope().event_id.clone()), MAX_RECORD_BYTES);
        let before = fs::read(paths.events_log(&id).unwrap()).unwrap();
        let mut writer = BlockingWriter::with_hook(paths.clone(), id.clone(), fail_once(point)).unwrap();
        assert!(writer.append(&next).is_err(), "{point:?}");
        assert_eq!(fs::read(paths.events_log(&id).unwrap()).unwrap(), before);
        writer.append(&next).unwrap();
        assert_eq!(full_scan(&paths, &id).unwrap().events.len(), 2);
        println!(
            "BLOB_FAILURE {point:?} no-ACK prefix={} root={}",
            sha256_hex(&before),
            paths.root().display()
        );
    }
}
#[test]
fn torn_tail_is_quarantined_before_truncation() {
    // Given a complete prefix and raw incomplete bytes; when recovered; then both are preserved.
    let (paths, id, _) = seeded();
    let log = paths.events_log(&id).unwrap();
    let prefix = fs::read(&log).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(b"torn-tail")
        .unwrap();
    assert_eq!(full_scan(&paths, &id).unwrap().events.len(), 1);
    for point in [
        IoPoint::QuarantineFileSync,
        IoPoint::QuarantineDirectorySync,
        IoPoint::QuarantinePublished,
    ] {
        assert!(BlockingWriter::with_hook(paths.clone(), id.clone(), fail_once(point)).is_err());
        assert_eq!(fs::read(&log).unwrap(), [prefix.as_slice(), b"torn-tail"].concat());
        println!(
            "QUARANTINE_FAILURE {point:?} original={} root={}",
            sha256_hex(&fs::read(&log).unwrap()),
            paths.root().display()
        );
    }
    drop(BlockingWriter::open(paths.clone(), id.clone()).unwrap());
    assert_eq!(fs::read(log).unwrap(), prefix);
    println!(
        "QUARANTINE_RECOVERED prefix={} root={}",
        sha256_hex(&prefix),
        paths.root().display()
    );
    let copies: Vec<_> = fs::read_dir(paths.session_dir(&id).unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(".quarantine-"))
        .collect();
    assert!(!copies.is_empty());
    for path in copies {
        assert_eq!(fs::read(path).unwrap(), b"torn-tail");
    }
}
#[test]
fn middle_damage_hash_and_missing_parent_are_read_only() {
    // Given damaged complete records; when opened; then no bytes are skipped or rewritten.
    for corruption in 0..3 {
        let (paths, id, first) = seeded();
        let next = event(Some(EventId::new_v4()), 1);
        let mut bytes = encode_record_line(first.envelope()).unwrap();
        match corruption {
            0 => bytes.extend_from_slice(b"not-json\n"),
            1 => {
                bytes[20] = if bytes[20] == b'a' { b'b' } else { b'a' };
            }
            2 => bytes.extend_from_slice(&encode_record_line(next.envelope()).unwrap()),
            _ => unreachable!(),
        }
        let log = paths.events_log(&id).unwrap();
        fs::write(&log, &bytes).unwrap();
        let report = full_scan(&paths, &id).unwrap();
        assert!(report.damage.is_some());
        assert!(BlockingWriter::open(paths.clone(), id.clone()).is_err());
        assert_eq!(fs::read(log).unwrap(), bytes);
    }
}
#[test]
fn unsafe_file_paths_and_permissions_are_rejected() {
    // Given an owned session; when a log is replaced by a symlink; then its target is untouched.
    let (paths, id, _) = seeded();
    let log = paths.events_log(&id).unwrap();
    let target = paths.root().join("untouched");
    fs::rename(&log, &target).unwrap();
    symlink(&target, &log).unwrap();
    let before = fs::read(&target).unwrap();
    assert!(BlockingWriter::open(paths.clone(), id.clone()).is_err());
    assert_eq!(fs::read(target).unwrap(), before);
    assert_eq!(
        fs::metadata(paths.session_dir(&id).unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}
/// Makes the log's name unsafe and names the file its content is in then.
type Damage = fn(&Path) -> PathBuf;

#[test]
fn a_log_made_unsafe_between_two_saves_is_refused() {
    fn symlinked(log: &Path) -> PathBuf {
        let copy = log.with_extension("copy");
        fs::rename(log, &copy).unwrap();
        symlink(&copy, log).unwrap();
        copy
    }
    fn hard_linked(log: &Path) -> PathBuf {
        let link = log.with_extension("link");
        fs::hard_link(log, &link).unwrap();
        link
    }
    fn readable(log: &Path) -> PathBuf {
        fs::set_permissions(log, fs::Permissions::from_mode(0o644)).unwrap();
        log.to_path_buf()
    }
    let damages: [Damage; 3] = [symlinked, hard_linked, readable];
    for (case, damage) in damages.into_iter().enumerate() {
        // Given a writer that has saved and still knows the file it wrote.
        let (paths, id) = fixture();
        let mut writer = BlockingWriter::open(paths.clone(), id.clone()).unwrap();
        let first = event(None, 0);
        writer.append(&first).unwrap();
        // When the log's name leads somewhere unsafe before the next save.
        let target = damage(&paths.events_log(&id).unwrap());
        let before = fs::read(&target).unwrap();
        // Then the save is refused and nothing is written through that name.
        let next = event(Some(first.envelope().event_id.clone()), 8);
        assert!(writer.append(&next).is_err(), "damage {case} was accepted");
        assert_eq!(fs::read(&target).unwrap(), before, "damage {case} was written through");
    }
}
#[test]
fn process_entry() {
    // This entry executes real writes both standalone and as an independently killed process.
    let Ok(root) = std::env::var("WRITER_CHILD_ROOT") else {
        acknowledged_record_survives_reopen();
        return;
    };
    let paths = SessionPaths::new(root);
    let id = SessionId::parse("durable").unwrap();
    let stop = std::env::var("WRITER_CHILD_POINT").unwrap();
    let mut writer = BlockingWriter::with_hook(
        paths.clone(),
        id.clone(),
        Box::new(move |point| {
            if format!("{point:?}") == stop {
                println!("STOP {point:?}");
                std::io::stdout().flush()?;
                let mut line = String::new();
                if std::io::stdin().read_line(&mut line)? == 0 {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
            }
            Ok(())
        }),
    )
    .unwrap();
    println!("LOCKED");
    std::io::stdout().flush().unwrap();
    let mut line = String::new();
    assert!(std::io::stdin().read_line(&mut line).unwrap() > 0);
    let scan = full_scan(&paths, &id).unwrap();
    let parent = scan.events.first().map(|e| e.event_id.clone());
    let mut reserved = event(parent, MAX_RECORD_BYTES);
    match &mut reserved {
        SealedEvent::Inline(envelope) | SealedEvent::Blob { envelope, .. } => {
            envelope.event_id = EventId::parse("22222222-2222-4222-8222-222222222222").unwrap();
            envelope.origin_id = OriginId::parse("33333333-3333-4333-8333-333333333333").unwrap();
            envelope.content_hash = envelope.content_hash_of().unwrap();
        }
    }
    writer.append(&reserved).unwrap();
    println!("ACK");
    std::io::stdout().flush().unwrap();
    std::io::stdin().read_line(&mut line).unwrap();
}
#[test]
fn process_death_releases_lock_and_preserves_commit_boundaries() {
    // Given pipe-synchronized independent processes; when killed at publication boundaries; then reopening is safe.
    let (repeated_paths, repeated_id, _) = seeded();
    for (point, repeated) in [
        ("LOCKED", false),
        ("BlobRenamed", false),
        ("BlobDirectorySync", false),
        ("BlobPublished", false),
        ("LogCreated", false),
        ("LogBodyWritten", false),
        ("LogDirectorySync", false),
        ("LogPublished", false),
        ("ACK", false),
        ("LogBodyWritten", true),
        ("LogDirectorySync", true),
        ("ACK", true),
    ] {
        let (paths, id) = if repeated {
            (repeated_paths.clone(), repeated_id.clone())
        } else if point == "LogCreated" {
            let (paths, id) = fixture();
            drop(BlockingWriter::open(paths.clone(), id.clone()).unwrap());
            (paths, id)
        } else {
            let (paths, id, _) = seeded();
            (paths, id)
        };
        let lock = paths.session_dir(&id).unwrap().join(".writer.lock");
        let inode = fs::metadata(&lock).unwrap().ino();
        let before = fs::read(paths.events_log(&id).unwrap()).unwrap_or_default();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "process_entry", "--nocapture"])
            .env("WRITER_CHILD_ROOT", paths.root())
            .env("WRITER_CHILD_POINT", point)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        // Child::wait closes a stdin handle left inside Child. Keep the gate
        // open until wait confirms death, so EOF cannot resume the paused write.
        let mut input = child.stdin.take().unwrap();
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        loop {
            if rx.recv_timeout(Duration::from_secs(30)).unwrap() == "LOCKED" {
                break;
            }
        }
        assert_eq!(
            BlockingWriter::open(paths.clone(), id.clone()).err().unwrap().code,
            StoreErrorCode::Busy
        );
        if point != "LOCKED" {
            input.write_all(b"go\n").unwrap();
            loop {
                let line = rx.recv_timeout(Duration::from_secs(90)).unwrap();
                assert!(line != "ACK" || point == "ACK", "did not hit {point}");
                if line == format!("STOP {point}") || (line == "ACK" && point == "ACK") {
                    break;
                }
            }
        }
        child.kill().unwrap();
        child.wait().unwrap();
        drop(input);
        reader.join().unwrap();
        drop(BlockingWriter::open(paths.clone(), id.clone()).unwrap());
        let after = fs::read(paths.events_log(&id).unwrap()).unwrap();
        assert!(after.starts_with(&before));
        if point == "LogBodyWritten" || point == "LogCreated" {
            assert_eq!(after, before, "a killed incomplete record cannot become complete");
        }
        assert_eq!(fs::metadata(lock).unwrap().ino(), inode);
        let report = full_scan(&paths, &id).unwrap();
        assert!(report.damage.is_none());
        if point == "ACK" || point == "LogPublished" {
            assert_eq!(report.events.len(), 2);
        }
        println!(
            "KILL {point} repeated={repeated} root={} prefix={} after={} ack={}",
            paths.root().display(),
            sha256_hex(&before),
            sha256_hex(&after),
            point == "ACK"
        );
    }
}

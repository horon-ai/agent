//! Durable archive and restore records. Hiding a session is an event, never a
//! deletion: the original log, blobs and every earlier archive record stay.
use crate::*;
use horon_agent_time::Timestamp;
use serde_json::json;
use std::fs::OpenOptions;
use std::io::Write;

/// What recording an archive or restore intent did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveOutcome {
    /// A new `ArchiveChanged` event is durable at the selected head.
    Recorded {
        event_id: EventId,
        cache_warning: Option<String>,
    },
    /// The selected head already carries the requested visibility.
    Unchanged { head: EventId },
}

impl ArchiveOutcome {
    /// The new event id, absent when nothing had to change.
    pub fn event_id(&self) -> Option<&EventId> {
        match self {
            Self::Recorded { event_id, .. } => Some(event_id),
            Self::Unchanged { .. } => None,
        }
    }
}

fn read_origin_id(path: &std::path::Path) -> Result<OriginId, StoreError> {
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(crate::blobs::unsafe_path(path));
    }
    OriginId::parse(String::from_utf8_lossy(&std::fs::read(path)?).trim())
}

fn remove_temp_file(path: &std::path::Path) -> Result<(), StoreError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The install origin recorded beside the store root, created on first use.
///
/// A per-install identity, not a credential. The file is owner-only and never
/// rewritten while it holds one. A file that lost it, for instance to a power
/// cut between its creation and its first write, gets a new identity: earlier
/// events keep theirs, and no session could be saved without one.
///
/// # Errors
/// Refuses a symlinked origin file or a missing store root.
pub fn origin_id(paths: &SessionPaths) -> Result<OriginId, StoreError> {
    let path = paths.root().join(".origin-id");
    let damaged = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => match read_origin_id(&path) {
            Err(error) if error.code == StoreErrorCode::InvalidRecord && metadata.is_file() => true,
            known => return known,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };

    let id = OriginId::new_v4();
    let temp = paths.root().join(format!(".origin-id.{}.tmp", uuid::Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    horon_agent_platform::fs::request_owner_only_mode(&mut options);
    let write_result = options.open(&temp).map_err(StoreError::from).and_then(|mut file| {
        file.write_all(id.as_str().as_bytes())?;
        crate::blobs::sync_file(&file, paths.sync_mode())
    });
    if let Err(error) = write_result {
        remove_temp_file(&temp)?;
        return Err(error);
    }

    // Publish the completed, flushed temp file via hard link so concurrent
    // callers never see a zero-byte or half-written `.origin-id`, and an
    // existing origin is never overwritten.
    let published = if damaged {
        std::fs::rename(&temp, &path)
    } else {
        std::fs::hard_link(&temp, &path)
    };
    match published {
        Ok(()) if damaged => {
            crate::blobs::sync_directory(paths.root(), paths.sync_mode())?;
            read_origin_id(&path)
        }
        Ok(()) => {
            remove_temp_file(&temp)?;
            crate::blobs::sync_directory(paths.root(), paths.sync_mode())?;
            Ok(id)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            remove_temp_file(&temp)?;
            read_origin_id(&path)
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            // Filesystems without hard links still publish complete bytes
            // atomically through rename; refuse an existing symlink first.
            if let Ok(metadata) = std::fs::symlink_metadata(&path)
                && metadata.file_type().is_symlink()
            {
                remove_temp_file(&temp)?;
                return Err(crate::blobs::unsafe_path(&path));
            }
            std::fs::rename(&temp, &path)?;
            crate::blobs::sync_directory(paths.root(), paths.sync_mode())?;
            read_origin_id(&path)
        }
        Err(error) => {
            remove_temp_file(&temp)?;
            Err(error.into())
        }
    }
}

/// Append one `ArchiveChanged` event to the session's selected head.
///
/// The exclusive session writer is taken before the head is read, so no other
/// process can append between the replay and the record. A live writer is
/// `Busy`, an absent original is `UnknownSession`, and diverged heads are
/// `ConflictHeads` rather than a silent choice of one branch.
///
/// # Errors
/// Returns the store error for a busy session, an absent log, diverged heads,
/// or failed durability. The original events are never modified.
pub fn record(
    paths: &SessionPaths,
    id: &SessionId,
    archived: bool,
    reason: &str,
) -> Result<ArchiveOutcome, StoreError> {
    let log = paths.events_log(id)?;
    match std::fs::symlink_metadata(&log) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(crate::blobs::unsafe_path(&log)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(StoreError::unknown_session("session has no original event log"));
        }
        Err(error) => return Err(error.into()),
    }
    let mut writer = BlockingWriter::open(paths.clone(), id.clone())?;
    let graph = EventGraph::open(paths, id)?;
    let head = graph.selected_head(crate::selection::selected(paths, id)?.as_ref())?;
    let current = graph.replay(Some(&head))?.archive().is_some_and(|state| state.archived);
    if current == archived {
        return Ok(ArchiveOutcome::Unchanged { head });
    }
    let event = EventDraft::new(
        id.clone(),
        EventId::new_v4(),
        Some(head),
        origin_id(paths)?,
        Timestamp::now(),
        EventKind::new(KnownEventKind::ArchiveChanged),
        json!({"archived": archived, "reason": reason}),
    )
    .seal()?;
    let event_id = event.envelope().event_id.clone();
    writer.append(&event)?;
    // The host-local selection file, when one exists, must follow the appended
    // child or the next facade load would replay the parent and never see this
    // record. The flag itself stays exactly as the facade wrote it.
    let head_file = paths.session_dir(id)?.join("local-head.json");
    let mut warning = None;
    if head_file.symlink_metadata().is_ok()
        && let Err(error) = crate::cache_io::publish(
            &mut crate::blobs::Disk::new(Box::new(|_| Ok(())), paths.sync_mode()),
            &head_file,
            &serde_json::to_vec(&event_id).map_err(crate::cache_io::json_error)?,
            &ReadProbe::default(),
        )
    {
        warning = Some(format!("local head: {:?}: {}", error.code, error.message));
    }
    // The original commit stands even when the derived cache cannot be rebuilt.
    if let Err(error) = writer.refresh_cache(Some(&event_id), ReadProbe::default()) {
        warning = Some(format!("cache: {:?}: {}", error.code, error.message));
    }
    Ok(ArchiveOutcome::Recorded {
        event_id,
        cache_warning: warning,
    })
}

/// Current visibility from the durable record, if one was ever written.
///
/// # Errors
/// Propagates original damage and missing blobs.
pub fn visibility(paths: &SessionPaths, id: &SessionId) -> Result<Option<bool>, StoreError> {
    let graph = EventGraph::open(paths, id)?;
    let view = crate::selection::replay(paths, id, &graph)?;
    Ok(view.archive().map(|state| state.archived))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("horon-origin-id-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn concurrent_origin_id_calls_return_one_shared_uuid_without_partial_reads() {
        for round in 0..8 {
            let dir = TempDir::new();
            let paths = SessionPaths::new(dir.0.clone());
            let workers = 12;
            let barrier = Arc::new(Barrier::new(workers));
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    let paths = paths.clone();
                    let barrier = Arc::clone(&barrier);
                    std::thread::spawn(move || {
                        barrier.wait();
                        origin_id(&paths)
                    })
                })
                .collect();

            let mut results = Vec::with_capacity(workers);
            for handle in handles {
                let id = handle
                    .join()
                    .expect("worker thread panicked")
                    .unwrap_or_else(|error| panic!("round {round}: concurrent origin_id failed: {error}"));
                results.push(id);
            }

            let expected = &results[0];
            assert!(
                results.iter().all(|id| id == expected),
                "round {round}: concurrent callers diverged: {results:?}"
            );
            let on_disk = std::fs::read_to_string(paths.root().join(".origin-id")).expect("read .origin-id");
            assert_eq!(on_disk, expected.as_str(), "round {round}: persisted uuid");
            let leftovers: Vec<_> = std::fs::read_dir(paths.root())
                .expect("read root")
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
                .collect();
            assert!(
                leftovers.is_empty(),
                "round {round}: leftover temp files: {leftovers:?}"
            );
        }
    }

    #[test]
    fn a_damaged_origin_file_gets_a_new_identity_once() {
        let dir = TempDir::new();
        let paths = SessionPaths::new(dir.0.clone());
        let path = paths.root().join(".origin-id");
        for damage in [&b""[..], b"\xff\0garbage", b"0b1c2d3e-4f50"] {
            std::fs::write(&path, damage).expect("write the damage");
            let id = origin_id(&paths).expect("a new identity");
            assert_eq!(origin_id(&paths).expect("the same identity"), id);
            assert_eq!(std::fs::read_to_string(&path).expect("read it back"), id.as_str());
        }
    }
}

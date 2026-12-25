use anyhow::Result;
use std::path::{Path, PathBuf};

use super::PersistVectorMode;
use crate::storage;

pub(crate) fn session_path_in_dir(base: &std::path::Path, session_id: &str) -> PathBuf {
    base.join("sessions").join(format!("{}.json", session_id))
}

pub(super) use crate::process_memory::estimate_json_bytes;

pub(super) fn persist_vector_mode_label(mode: PersistVectorMode) -> &'static str {
    match mode {
        PersistVectorMode::Clean => "clean",
        PersistVectorMode::Append => "append",
        PersistVectorMode::Full => "full",
    }
}

pub fn session_path(session_id: &str) -> Result<PathBuf> {
    let base = storage::horon_agent_dir()?;
    Ok(session_path_in_dir(&base, session_id))
}

/// The store root every reader enumerates, with the OS temp-dir alias resolved.
///
/// The paths carry the configured durability level, so an original written
/// through them - by a reader that republishes a receipt as much as by a turn -
/// flushes the way the operator asked for.
pub fn store_paths() -> Result<horon_agent_session_store::SessionPaths> {
    let home = storage::horon_agent_dir()?;
    let home = if home.exists() { home.canonicalize()? } else { home };
    Ok(horon_agent_session_store::SessionPaths::new(home.join("sessions"))
        .with_sync_mode(crate::config::config().storage_sync_mode()))
}

pub fn session_journal_path_from_snapshot(path: &Path) -> PathBuf {
    let mut name = path.file_stem().map(|stem| stem.to_os_string()).unwrap_or_default();
    name.push(".journal.jsonl");
    path.with_file_name(name)
}

pub fn session_journal_path(session_id: &str) -> Result<PathBuf> {
    Ok(session_journal_path_from_snapshot(&session_path(session_id)?))
}

/// How long a purge waits for the session's writer. A listing that repairs the
/// row of an idle session owns it for a moment; an open session keeps it.
const PURGE_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Exclusive maintenance ownership of the same stable lock used by writers.
pub(super) struct OriginalPurge {
    _writer: horon_agent_session_store::BlockingWriter,
    original: PathBuf,
    id: horon_agent_session_store::SessionId,
}

impl OriginalPurge {
    pub(super) fn acquire(session_id: &str) -> Result<Self> {
        let id = horon_agent_session_store::SessionId::parse(session_id)?;
        anyhow::ensure!(
            !session_id.eq_ignore_ascii_case("edit-stats"),
            "edit-stats is a shared store directory, not a session"
        );
        let paths = store_paths()?;
        // Do not replay or repair a corrupt log merely to erase it. Acquire
        // even for a snapshot-only or absent session to serialize first writes.
        let started = std::time::Instant::now();
        let writer = loop {
            match horon_agent_session_store::BlockingWriter::lock_for_exchange(
                paths.clone(),
                id.clone(),
                (Box::new(|_| Ok(())), Default::default()),
            ) {
                Err(error) if error.retryable && started.elapsed() < PURGE_WAIT => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                taken => break taken?,
            }
        };
        let original = paths.session_dir(&id)?;
        Ok(Self {
            _writer: writer,
            original,
            id,
        })
    }

    /// Remove originals without replacing or unlinking the writer lock inode.
    pub(super) fn discard(&self) -> Result<Vec<PathBuf>> {
        let session_id = self.id.as_str();
        let mut removed = Vec::new();
        for entry in std::fs::read_dir(&self.original)? {
            let entry = entry?;
            if entry
                .file_name()
                .eq_ignore_ascii_case(std::ffi::OsStr::new(".writer.lock"))
            {
                continue;
            }
            let path = entry.path();
            if super::purge::remove_target(&path, entry.file_type()?.is_dir())? {
                removed.push(path);
            }
        }
        let snapshot = session_path(session_id)?;
        for path in [
            session_journal_path_from_snapshot(&snapshot),
            snapshot.with_extension("bak"),
            snapshot,
        ] {
            // A same-named directory can be a different dotted session id.
            // Remove just the old file; never reinterpret it as a tree.
            match std::fs::remove_file(&path) {
                Ok(()) => removed.push(path),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) => {}
                Err(error) => return Err(error.into()),
            }
        }
        if let Ok(path) = crate::artifacts::session_dir(session_id)
            && super::purge::remove_target(&path, true)?
        {
            removed.push(path);
        }
        Ok(removed)
    }
}

/// Remove the originals of a staged session that never reached the user.
/// Its staging writer must already have been released.
pub fn discard_session_original(session_id: &str) -> Result<()> {
    let guard = OriginalPurge::acquire(session_id)?;
    guard.discard()?;
    super::purge::remove_target(&store_paths()?.root().join(".catalog.dirty").join(session_id), false)?;
    Ok(())
}

pub fn session_exists(session_id: &str) -> bool {
    if let Ok(paths) = super::event_store::paths()
        && let Ok(id) = horon_agent_session_store::SessionId::parse(session_id)
        && let Ok(path) = paths.events_log(&id)
        && path.exists()
    {
        return true;
    }
    session_path(session_id).map(|path| path.exists()).unwrap_or(false)
}

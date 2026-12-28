//! Host-local listing index. Session locks are acquired only outside catalog locks.
use crate::blobs::{Disk, checked_file, existing_or_new_file};
use crate::cache_io::{Stamp, decode, encode, publish_derived};
use crate::catalog_row::CatalogEntry;
pub use crate::catalog_row::{BRANCH_EXTENSION, SessionListing, SkippedEntry, Summary};
use crate::checkpoint::SessionCache;
use crate::*;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// Whether adding `added` bytes to an index of `total` bytes is when its dead
/// bytes are counted.
///
/// Counting reads every row, so it waits until the index has grown by an eighth
/// to a quarter of its size since the last time. A commit then costs the same
/// however many sessions there are.
fn counts_dead_bytes(total: u64, added: u64) -> bool {
    let step = (total.next_power_of_two() / 8).max(4096);
    total / step != total.saturating_add(added) / step
}

/// Exact dead-byte thresholds; equality does not compact.
pub fn needs_compaction(dead: u64, live: u64) -> bool {
    dead > live.saturating_mul(2) || dead > 64 * 1024 * 1024
}

struct CatalogLock(File);

impl Drop for CatalogLock {
    fn drop(&mut self) {
        // A concurrently spawned child can retain the same open file description
        // until exec. Closing only our handle would leave the listing locked.
        if let Err(error) = self.0.unlock() {
            eprintln!("could not release the session catalog lock: {error}");
        }
    }
}

fn lock(paths: &SessionPaths) -> Result<CatalogLock, StoreError> {
    // The store root is the anchor for every other private path: a permissive
    // root would let another user replace the catalog underneath this lock.
    // Windows keeps it private through the agent home's inherited ACL, so only
    // its type is verified there.
    if !horon_agent_platform::fs::is_private_dir(&fs::symlink_metadata(paths.root())?) {
        return Err(crate::blobs::unsafe_path(paths.root()));
    }
    let path = paths.root().join(".catalog.lock");
    let file = existing_or_new_file(&path)?;
    crate::writer::lock_exclusive_named(&file, "catalog index")?;
    Ok(CatalogLock(file))
}

/// How long a listing waits for the row another process is writing.
const LISTING_WAIT: Duration = Duration::from_secs(2);
/// How long a finished commit waits before it leaves its row to the next reader.
const ROW_WAIT: Duration = Duration::from_millis(100);

/// Take the catalog lock, waiting up to `limit` for whoever holds it.
///
/// A holder writes one row and lets go, so contention lasts for moments. The
/// wait is bounded because a holder can also be a stopped process.
fn lock_within(paths: &SessionPaths, limit: Duration) -> Result<CatalogLock, StoreError> {
    let started = Instant::now();
    loop {
        match lock(paths) {
            Err(error) if error.code == StoreErrorCode::Busy && started.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(1));
            }
            taken => return taken,
        }
    }
}

/// The session directories one listing can read, and the entries it refused.
struct Scan {
    ids: Vec<SessionId>,
    skipped: Vec<SkippedEntry>,
}

/// Whether a refusal is about this one entry rather than about the store.
///
/// A path the private-path check refuses says nothing about the other sessions:
/// an older build left it permissive, and hiding every session behind it is
/// worse than leaving it out. A malformed identity or an unreadable store stays
/// fatal, because neither is confined to the entry that raised it.
fn entry_local(error: &StoreError) -> bool {
    error.code == StoreErrorCode::UnsafePath
}

/// Whether one session's originals could not be summarized: a damaged record, a
/// missing blob, or an event this build does not know. The caller names that
/// session and keeps the others. A busy, migrating or undurable store is not
/// confined to the session that met it.
fn damaged_session(error: &StoreError) -> bool {
    !matches!(
        error.code,
        StoreErrorCode::Busy
            | StoreErrorCode::DurabilityUnsupported
            | StoreErrorCode::MigrationRequired
            | StoreErrorCode::MigrationIncomplete
            | StoreErrorCode::SourceConflict
            | StoreErrorCode::Internal
    )
}

fn skipped_session(paths: &SessionPaths, id: &SessionId, error: StoreError) -> SkippedEntry {
    SkippedEntry {
        path: paths.root().join(id.as_str()),
        reason: format!("session {} cannot be read: {}", id.as_str(), error.message),
    }
}

fn sessions(paths: &SessionPaths) -> Result<Scan, StoreError> {
    let mut ids = Vec::new();
    let mut skipped = Vec::new();
    for entry in fs::read_dir(paths.root())? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        // Preserved legacy files are not session directories. file_type does not
        // follow symlinks, so those still reach the existing unsafe-path guard.
        if entry.file_type()?.is_file() {
            continue;
        }
        // This sibling contains edit-counter sidecars, not session originals.
        if name == "edit-stats" {
            match crate::legacy_bundle::safe_path(&entry.path()) {
                Ok(()) => continue,
                Err(error) if entry_local(&error) => {
                    skipped.push(SkippedEntry {
                        path: entry.path(),
                        reason: error.message,
                    });
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        let id = SessionId::parse(name.to_string_lossy().as_ref())?;
        let directory = match paths.session_dir(&id) {
            Ok(directory) => directory,
            Err(error) if entry_local(&error) => {
                skipped.push(SkippedEntry {
                    path: entry.path(),
                    reason: error.message,
                });
                continue;
            }
            Err(error) => return Err(error),
        };
        if directory.join("events.jsonl").exists() {
            ids.push(id);
        }
    }
    Ok(Scan { ids, skipped })
}

fn rows(bytes: &[u8]) -> Result<BTreeMap<SessionId, CatalogEntry>, StoreError> {
    if !bytes.is_empty() && bytes.last() != Some(&b'\n') {
        return Err(crate::recovery::corrupt("truncated catalog"));
    }
    let mut rows = BTreeMap::new();
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        let row: CatalogEntry = decode(line)?;
        rows.insert(row.session_id.clone(), row);
    }
    Ok(rows)
}
fn row_bytes(rows: &BTreeMap<SessionId, CatalogEntry>) -> Result<Vec<u8>, StoreError> {
    let mut bytes = Vec::new();
    for row in rows.values() {
        bytes.extend(encode(row)?);
        bytes.push(b'\n');
    }
    Ok(bytes)
}
fn summaries(paths: &SessionPaths) -> Result<BTreeMap<SessionId, CatalogEntry>, StoreError> {
    let probe = ReadProbe::default();
    let mut result = BTreeMap::new();
    for id in sessions(paths)?.ids {
        let file = paths.session_dir(&id)?.join("summary.json");
        if let Ok(row) = probe.bounded(&file).and_then(|b| decode::<CatalogEntry>(&b))
            && row.session_id == id
        {
            result.insert(id, row);
        }
    }
    Ok(result)
}

/// Outcome of one session's listing-row publication.
///
/// A row and its .catalog.dirty marker are one unit: a deferred row is neither
/// written nor cleared, so the next listing or cache repair publishes it instead
/// of reporting a stale entry as current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowWrite {
    /// The row is durable in the shared index and its marker is cleared.
    Written,
    /// Another process owns the catalog; nothing was written and the row stays due.
    Deferred,
}

/// The typed ownership contention that defers one listing row.
///
/// The code stays StoreErrorCode::Busy, because retrying is the right response,
/// while the message names the catalog rather than a session writer.
pub(crate) fn deferred_row() -> StoreError {
    StoreError::busy("catalog index is owned by another writer; listing row is due")
}

pub(crate) fn publish_row(
    paths: &SessionPaths,
    row: &CatalogEntry,
    disk: &mut Disk,
    probe: &ReadProbe,
) -> Result<RowWrite, StoreError> {
    // The catalog is a shared, rebuildable listing index: another process
    // holding it delays one row, and it never invalidates this session's own
    // checkpoint. The row stays due through its dirty marker.
    let _lock = match lock_within(paths, ROW_WAIT) {
        Ok(lock) => lock,
        Err(error) if error.code == StoreErrorCode::Busy => return Ok(RowWrite::Deferred),
        Err(error) => return Err(error),
    };
    let path = paths.root().join(".catalog.index.jsonl");
    let mut line = encode(row)?;
    line.push(b'\n');
    disk.hit(IoPoint::CatalogWrite)?;
    if !append_row(&path, &line, disk, probe)? {
        rewrite_rows(paths, row, &line, (disk, probe))?;
    }
    disk.hit(IoPoint::CatalogPublished)?;
    let dirty = paths.root().join(".catalog.dirty").join(row.session_id.as_str());
    match checked_file(&dirty, false) {
        Ok(_) => {
            fs::remove_file(&dirty)?;
            disk.hit(IoPoint::DirtyRemoved)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(RowWrite::Written)
}

/// Append `line` to the index without reading the other rows.
///
/// `false` leaves the index as it is: it is absent, unsafe or cut off in the
/// middle of a row, or its dead bytes are to be counted. A damaged row further up
/// is found by that count or by the next listing, which both replace the file.
fn append_row(path: &Path, line: &[u8], disk: &mut Disk, probe: &ReadProbe) -> Result<bool, StoreError> {
    let Ok(mut file) = checked_file(path, true) else {
        return Ok(false);
    };
    let total = file.seek(SeekFrom::End(0))?;
    if counts_dead_bytes(total, size(line)?) {
        return Ok(false);
    }
    if total > 0 {
        let mut last = [0];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last != *b"\n" {
            return Ok(false);
        }
    }
    extend_index(&mut file, (path, total), line, (disk, probe))?;
    Ok(true)
}

fn size(bytes: &[u8]) -> Result<u64, StoreError> {
    u64::try_from(bytes.len()).map_err(|_| crate::recovery::corrupt("catalog size"))
}

/// Write `line` at the end of the index `file`.
///
/// A listing row is derived: the dirty marker beside the original says it is due,
/// and the next listing or repair republishes it. Nothing is flushed here, so a
/// crash can only cost a rebuild.
fn extend_index(
    file: &mut File,
    (path, total): (&Path, u64),
    line: &[u8],
    (disk, probe): (&mut Disk, &ReadProbe),
) -> Result<(), StoreError> {
    file.seek(SeekFrom::Start(total))?;
    file.write_all(line)?;
    disk.hit(IoPoint::CatalogRowStaged)?;
    probe.note_write(path, total, line.len())
}

/// Add `row`, already encoded as `line`, to an index whose rows are all read:
/// rewrite it when it is damaged or mostly dead, and append otherwise.
fn rewrite_rows(
    paths: &SessionPaths,
    row: &CatalogEntry,
    line: &[u8],
    (disk, probe): (&mut Disk, &ReadProbe),
) -> Result<(), StoreError> {
    let path = paths.root().join(".catalog.index.jsonl");
    let old = probe.read(&path);
    let (mut current, total) = match old.and_then(|bytes| Ok((rows(&bytes)?, size(&bytes)?))) {
        Ok((rows, total)) => (rows, Some(total)),
        Err(_) => (summaries(paths)?, None),
    };
    current.insert(row.session_id.clone(), row.clone());
    let live = row_bytes(&current)?;
    let live_size = size(&live)?;
    match total {
        Some(total) if !needs_compaction((total + size(line)?).saturating_sub(live_size), live_size) => {
            extend_index(&mut checked_file(&path, true)?, (&path, total), line, (disk, probe))
        }
        _ => publish_derived(disk, &path, &live, probe),
    }
}

/// One session's listing row, so a caller can isolate an unreadable original.
///
/// [`list`] leaves out a session it cannot summarize. A caller that has to
/// resolve one session on its own, or report its damage, goes through here.
/// # Errors
/// Returns this session's original damage, and the errors of [`list`].
pub fn row(paths: &SessionPaths, id: &SessionId, probe: ReadProbe) -> Result<Summary, StoreError> {
    crate::legacy_completion::check(paths, &probe)?;
    let cache = SessionCache::new(paths.clone(), probe.clone());
    cache.catalog_entry(id)?.materialize(paths, &probe)
}

/// Lists bounded summary metadata and reports the entries it refused.
///
/// One directory the private-path check refuses, or one session whose originals
/// are damaged, must not hide every other session: the entry is skipped, its
/// reason says what is wrong, and the rest of the listing is returned as usual.
/// [`list`] drops that report; a caller with a log calls this and logs
/// [`SkippedEntry::warning`].
///
/// Every row describes its session as it was at some moment during the call. A
/// session whose stored row is due is read from its originals, also while another
/// writer owns it, and one that has no complete record yet is not listed.
/// # Errors
/// Returns an unreadable store, and Busy when the catalog stays locked for seconds.
pub fn list_with_skipped(paths: &SessionPaths, probe: ReadProbe) -> Result<SessionListing, StoreError> {
    listing(paths, probe, false)
}

/// Lists for a process that resumes one of the sessions and ends.
///
/// The session written last is the one such a process most likely resumes. Its
/// row is read from its log, nothing is published for it, and what was read is
/// kept for the load that follows ([`crate::resume_once`]).
/// # Errors
/// Returns the same errors as [`list_with_skipped`].
pub fn list_to_resume(paths: &SessionPaths, probe: ReadProbe) -> Result<SessionListing, StoreError> {
    listing(paths, probe, true)
}

/// Lists session by session, for when the shared index stays locked.
///
/// A session another writer owns is left out; one whose originals are damaged is
/// reported as skipped.
/// # Errors
/// Returns an unreadable store.
pub fn list_unindexed(paths: &SessionPaths, probe: ReadProbe) -> Result<SessionListing, StoreError> {
    let mut listing = SessionListing::default();
    for source in crate::reader::sources(paths)? {
        if source.layout != crate::reader::SourceLayout::Canonical {
            continue;
        }
        match row(paths, &source.session_id, probe.clone()) {
            Ok(row) => listing.rows.push(row),
            Err(error) if error.code == StoreErrorCode::Busy => {}
            Err(error) if damaged_session(&error) => {
                listing.skipped.push(skipped_session(paths, &source.session_id, error));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(listing)
}

fn listing(paths: &SessionPaths, probe: ReadProbe, to_resume: bool) -> Result<SessionListing, StoreError> {
    crate::legacy_completion::check(paths, &probe)
        .map_err(|error| catalog_error("check for a legacy session index", error))?;
    let snapshot = {
        let _lock = lock_within(paths, LISTING_WAIT).map_err(|error| catalog_error("read the catalog lock", error))?;
        probe
            .read(&paths.root().join(".catalog.index.jsonl"))
            .and_then(|b| rows(&b))
    };
    let mut repair_catalog = snapshot.is_err();
    let mut snapshot = snapshot.unwrap_or_default();
    let cache = SessionCache::new(paths.clone(), probe.clone());
    let scan = sessions(paths).map_err(|error| catalog_error("scan session directories", error))?;
    let mut skipped = scan.skipped;
    let ids = scan.ids;
    let mut live: std::collections::HashSet<SessionId> = ids.iter().cloned().collect();
    snapshot.retain(|id, _| live.contains(id));
    let mut sources = Vec::with_capacity(ids.len());
    for id in ids {
        let source = paths
            .events_log(&id)
            .and_then(|path| Stamp::read(&path))
            .map_err(|error| catalog_error("read the session event stamp", error))?;
        sources.push((id, source));
    }
    let resumable = sources
        .iter()
        .max_by_key(|(_, source)| source.written())
        .filter(|_| to_resume)
        .map(|(id, _)| id.clone());
    for (id, source) in &sources {
        let valid = snapshot.get(id).is_some_and(|s| s.source == *source);
        let summary = paths
            .session_dir(id)
            .map_err(|error| catalog_error("locate the session summary", error))?
            .join("summary.json");
        let summary_valid = probe
            .bounded(&summary)
            .and_then(|b| decode::<CatalogEntry>(&b))
            .is_ok_and(|s| s.session_id == *id && s.source == *source);
        let dirty = || {
            crate::cache_io::dirty_present(paths, Some(id))
                .map_err(|error| catalog_error("check the session dirty marker", error))
        };
        if !valid || !summary_valid || dirty()? {
            let to_resume = resumable.as_ref() == Some(id);
            let row = if to_resume {
                cache.resumable_entry(id)
            } else {
                cache.catalog_entry(id)
            };
            match row {
                Ok(row) => {
                    repair_catalog |= !valid && !to_resume;
                    snapshot.insert(id.clone(), row);
                }
                // The log exists but its first record was never completed, so
                // nobody was told that this session exists.
                Err(error) if error.code == StoreErrorCode::UnknownSession => {
                    live.remove(id);
                    snapshot.remove(id);
                }
                Err(error) if damaged_session(&error) => {
                    live.remove(id);
                    snapshot.remove(id);
                    skipped.push(skipped_session(paths, id, error));
                }
                Err(error) => return Err(catalog_error("read session metadata", error)),
            }
        }
    }
    // Never hold this lock during repair.
    let _lock =
        lock_within(paths, LISTING_WAIT).map_err(|error| catalog_error("take the final catalog lock", error))?;
    if let Ok(current) = probe
        .read(&paths.root().join(".catalog.index.jsonl"))
        .and_then(|b| rows(&b))
    {
        // Only rows whose original still exists may rejoin the snapshot. The
        // index is derived and may still carry a row for a session that was
        // removed since it was written; merging those back would list a
        // deleted session in every later listing, because nothing rewrites the
        // index until some other session changes.
        for (id, row) in current {
            // A log only grows, so the row that covers more of it is the newer
            // one: an index row that is still due never replaces what was read.
            let newer = snapshot.get(&id).is_none_or(|read| read.source.len <= row.source.len);
            if newer && live.contains(&id) {
                snapshot.insert(id, row);
            }
        }
    }
    if repair_catalog {
        let mut disk = Disk::new(Box::new(|_| Ok(())), paths.sync_mode());
        publish_derived(
            &mut disk,
            &paths.root().join(".catalog.index.jsonl"),
            &row_bytes(&snapshot)?,
            &probe,
        )
        .map_err(|error| catalog_error("publish the derived session catalog", error))?;
    }
    drop(_lock);
    let mut result = Vec::with_capacity(snapshot.len());
    for (id, entry) in snapshot {
        match entry.materialize(paths, &probe) {
            Ok(row) => result.push(row),
            Err(error) if damaged_session(&error) => skipped.push(skipped_session(paths, &id, error)),
            Err(error) => return Err(catalog_error("read catalog entries", error)),
        }
    }
    result.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.session_id.cmp(&b.session_id)));
    Ok(SessionListing { rows: result, skipped })
}

fn catalog_error(operation: &str, mut error: StoreError) -> StoreError {
    if error.code == crate::StoreErrorCode::Io {
        error.message = format!("could not {operation}: {}", error.message);
    }
    error
}

/// Lists bounded summary metadata; never parses a transcript on a clean hit.
///
/// A caller that has to report what the listing refused uses
/// [`list_with_skipped`]; this form keeps only the rows.
/// # Errors
/// Returns the same errors as [`list_with_skipped`].
pub fn list(paths: &SessionPaths, probe: ReadProbe) -> Result<Vec<Summary>, StoreError> {
    Ok(list_with_skipped(paths, probe)?.rows)
}

/// Read already-published catalog rows without locking or writing any file.
pub fn cached_rows_readonly(paths: &SessionPaths) -> BTreeMap<SessionId, Summary> {
    let probe = ReadProbe::default();
    let Ok(bytes) = probe.read(&paths.root().join(".catalog.index.jsonl")) else {
        return BTreeMap::new();
    };
    let Ok(entries) = rows(&bytes) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (id, entry) in entries {
        if let Ok(row) = entry.materialize(paths, &probe) {
            out.insert(id, row);
        }
    }
    out
}

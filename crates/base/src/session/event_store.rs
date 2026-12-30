//! Durable binding and transient original replay. No whole-history runtime cache.
use super::{Session, event_actor::Writer};
use anyhow::{Context, Result, bail};
use horon_agent_session_store as store;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Publish a host-local file the originals cannot rebuild.
///
/// The selected head, its explicit flag, the external-source receipt and the
/// runtime binding are local state the event log does not carry, so the file and
/// the rename into place are flushed with the configured durability level
/// before the caller continues.
pub(super) fn publish_local_durable<T: serde::Serialize>(
    path: &Path,
    value: &T,
    mode: horon_agent_platform::SyncMode,
) -> Result<()> {
    if publish_local_file(path, value, mode)? {
        sync_local_directory(path, mode)?;
    }
    Ok(())
}

/// Publish a host-local value that is rebuilt from the originals when it is lost.
///
/// A derived file is replaced by rename and never flushed: a crash can only
/// invalidate it, and the restore path then reconstructs it from the event log.
pub(super) fn publish_local_derived<T: serde::Serialize>(path: &Path, value: &T) -> Result<()> {
    publish_renamed(path, value, None)?;
    Ok(())
}

/// Write `value` into `path` by rename, reporting whether the bytes changed.
///
/// An unchanged file is already durable, so rewriting it would only add a flush
/// and a rename for state that did not move. The caller flushes the directory
/// once for all the files it published in one step.
pub(super) fn publish_local_file<T: serde::Serialize>(
    path: &Path,
    value: &T,
    mode: horon_agent_platform::SyncMode,
) -> Result<bool> {
    publish_renamed(path, value, Some(mode))
}

/// Replace `path` by rename, flushing the staged file when `mode` asks for it.
fn publish_renamed<T: serde::Serialize>(
    path: &Path,
    value: &T,
    mode: Option<horon_agent_platform::SyncMode>,
) -> Result<bool> {
    use std::io::Write;
    let bytes = serde_json::to_vec(value)?;
    let unchanged = matches!(std::fs::symlink_metadata(path), Ok(metadata) if metadata.is_file())
        && std::fs::read(path).is_ok_and(|current| current == bytes);
    if unchanged {
        return Ok(false);
    }
    let directory = path.parent().context("local state parent missing")?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(&bytes)?;
    if let Some(mode) = mode {
        horon_agent_platform::sync_file(temporary.as_file(), mode)?;
    }
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(true)
}

/// Flush one directory entry for the local files published in `path`.
fn sync_local_directory(path: &Path, mode: horon_agent_platform::SyncMode) -> Result<()> {
    let directory = path.parent().context("local state parent missing")?;
    horon_agent_platform::sync_dir(directory, mode)?;
    Ok(())
}

/// Flush the session directory once for every local original a commit published.
///
/// Every caller that published a local file ([`publish_local_file`], [`select`],
/// the runtime binding) calls this once after the last of them, so one step
/// pays one directory flush however many of its files changed.
pub(super) fn sync_local_state(paths: &store::SessionPaths, id: &store::SessionId) -> Result<()> {
    horon_agent_platform::sync_dir(&paths.session_dir(id)?, paths.sync_mode())?;
    Ok(())
}

/// Detached handle to an idle session writer whose OS `.writer.lock` closes on drop.
#[derive(Debug)]
pub struct IdleWriter {
    #[expect(
        dead_code,
        reason = "keeps the session writer alive only until dropped on blocking I/O"
    )]
    writer: Arc<Writer>,
}

/// The event log as this facade last digested it.
#[derive(Debug, Clone)]
pub(super) struct LogView {
    pub digest: store::RunningDigest,
    /// The file's identity at that moment; empty when it changed meanwhile, so
    /// the view never matches a later file.
    pub stamp: String,
}

#[derive(Debug, Clone, Default)]
pub(super) struct EventState {
    pub paths: Option<store::SessionPaths>,
    pub bound_id: Option<String>,
    pub head: Option<store::EventId>,
    pub source_hash: Option<String>,
    /// What `source_hash` was computed from, so an unchanged log is not read
    /// again and an appended one costs only its new bytes.
    pub log: Option<Box<LogView>>,
    /// This store's origin identity, which never changes once it exists.
    pub origin: Option<store::OriginId>,
    pub active_start: usize,
    pub pending: Vec<store::SealedEvent>,
    pub pending_base_len: usize,
    pub writer: Option<Arc<Writer>>,
    /// Last saved compaction snapshot: `None` before the first save, `Some(None)`
    /// when saved without compaction, and `Some(Some(value))` when saved with one.
    /// Avoids allocating a `serde_json::Map` (`BTreeMap` leaf) on every idle session.
    pub auxiliary_compaction: Option<Option<Box<serde_json::Value>>>,
    pub auxiliary_digest: Option<String>,
    pub strip_images: bool,
    pub image_budget: Option<usize>,
    pub auxiliary_stripped: bool,
    pub tools: super::event_tools::ToolChain,
    pub explicit_head: bool,
    pub prefix_usage: Option<Box<crate::protocol::TokenUsageTotals>>,
    pub prefix_visible: usize,
    pub compaction_executable: bool,
    pub identity: Option<Box<super::event_compaction::RouteIdentity>>,
    pub fork_source: Option<Box<serde_json::Value>>,
    pub external_source: Option<Box<(PathBuf, String)>>,
    /// What this session saved last, and what the store's own projection states.
    /// They are one value unless a local execution binding differs.
    pub metadata: Option<Arc<store::SessionMetadata>>,
    pub source_metadata: Option<Arc<store::SessionMetadata>>,
    pub local_binding: Option<Box<super::event_wire::LocalRuntime>>,
    /// Whether `local-runtime.json` on disk was already confirmed to state
    /// `local_binding` at the newest known rev, so unchanged commits can skip
    /// re-reading and re-parsing the mirror file.
    pub binding_on_disk: bool,
    /// Whether the implicit-head state (no explicit selection on disk) was
    /// already confirmed while holding the session writer lock.
    pub implicit_head_confirmed: bool,
    /// The newest session binding the runtime journal carries, read at load or
    /// recorded when a run row carrying it is durable. A mirror publish of this
    /// binding takes its `rev` and needs no flush.
    pub confirmed_binding: Option<Box<crate::durable_runtime::Binding>>,
    /// A binding whose journal row is being written beside the next commit.
    pub expected_row: Option<Box<(crate::durable_runtime::Binding, super::RowLanding)>>,
    /// Whether the last save was answered before it was durable.
    pub unconfirmed: bool,
    pub blocked: Option<Box<store::StoreError>>,
    pub reset_requested: bool,
    pub generation: u64,
    /// Whether this process is expected to end soon after its last commit, so
    /// derived files wait for a pause. Only a one-shot run enables this.
    pub short_run: bool,
    /// A memory-only session never writes its event log, checkpoint, catalog
    /// row or writer lock. Only `horon-agent run --no-session` enables this.
    pub memory_only: bool,
    pub pending_additional_dirs_reminder: Option<String>,
    pub persist_state: super::journal::SessionPersistState,
    pub provider_messages_cache: Option<Box<super::journal::ProviderMessagesCache>>,
    pub provider_messages_revision: u64,
    pub provider_messages_compaction_generation: u64,
    pub provider_context_materializations: u64,
    pub provider_context_clones: u64,
    pub memory_profile_cache: Option<Box<super::memory_profile::SessionMemoryProfileCache>>,
    pub memory_profile_clean: bool,
}

impl EventState {
    /// Remember the metadata a load found, in the source's copy when they agree.
    pub(super) fn set_metadata(&mut self, metadata: store::SessionMetadata) {
        self.metadata = Some(match &self.source_metadata {
            Some(source) if **source == metadata => Arc::clone(source),
            _ => Arc::new(metadata),
        });
    }

    pub(super) fn compaction_changed(&self, compaction: Option<&super::StoredCompactionState>) -> Result<bool> {
        match (&self.auxiliary_compaction, compaction) {
            (None, _) => Ok(true),
            (Some(None), None) => Ok(false),
            (Some(None), Some(_)) | (Some(Some(_)), None) => Ok(true),
            (Some(Some(stored)), Some(state)) => Ok(stored.as_ref() != &serde_json::to_value(state)?),
        }
    }

    pub(super) fn record_compaction(&mut self, compaction: Option<&super::StoredCompactionState>) -> Result<()> {
        self.auxiliary_compaction = Some(match compaction {
            None => None,
            Some(state) => Some(Box::new(serde_json::to_value(state)?)),
        });
        Ok(())
    }
}

pub(super) fn validate_external(source: &(PathBuf, String)) -> Result<()> {
    let bytes = std::fs::read(&source.0).context("SourceConflict: explicit snapshot disappeared")?;
    anyhow::ensure!(
        store::sha256_hex(&bytes) == source.1,
        "SourceConflict: explicit snapshot changed"
    );
    Ok(())
}

pub(super) fn external_source(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Option<(PathBuf, String)>> {
    let receipt = paths.session_dir(id)?.join("local-explicit-source.json");
    match std::fs::read(receipt) {
        Ok(bytes) => {
            let source = serde_json::from_slice(&bytes)?;
            validate_external(&source)?;
            Ok(Some(source))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn paths() -> Result<store::SessionPaths> {
    super::storage_paths::store_paths()
}

pub(super) fn graph(paths: &store::SessionPaths, id: &store::SessionId) -> Result<store::EventGraph> {
    let report = store::full_scan(paths, id)?;
    if !report.torn_tail.is_empty() && report.damage.is_none() {
        bail!("incomplete original tail requires writer recovery");
    }
    graph_from_scan(paths, id, &report)
}

pub(super) fn graph_from_scan(
    paths: &store::SessionPaths,
    id: &store::SessionId,
    report: &store::ScanReport,
) -> Result<store::EventGraph> {
    Ok(store::EventGraph::from_scan(id, report, |event| {
        let reference = event
            .payload_ref
            .as_ref()
            .ok_or_else(|| store::StoreError::unknown_session("missing original blob reference"))?;
        let bytes = std::fs::read(paths.blob_file(id, &reference.sha256)?)?;
        horon_agent_perf_counters::record_blob_bytes_read(bytes.len() as u64);
        horon_agent_perf_counters::record_store_bytes_read(bytes.len() as u64);
        Ok(bytes)
    })?)
}

/// Digest of the whole event log, streamed through one fixed buffer.
///
/// The bytes hashed are exactly the bytes on disk, so the hex equals a
/// whole-file read fed to [`store::sha256_hex`]. Only the peak temporary
/// allocation changed: the log is no longer held in memory. The read volume is
/// unchanged - every byte is still hashed, and still counted.
pub(super) fn source_hash(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Option<String>> {
    Ok(read_log(paths, id)?.map(|log| log.digest.hex()))
}

/// Digest the whole event log and remember which file it was.
pub(super) fn read_log(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Option<LogView>> {
    read_log_to(paths, id, u64::MAX)
}

/// Digest the first `end` bytes of the event log, which its owner may be extending.
///
/// The view matches the file only while the file holds nothing else, so a
/// session read this way cannot be saved over records it never saw.
pub(super) fn read_log_to(paths: &store::SessionPaths, id: &store::SessionId, end: u64) -> Result<Option<LogView>> {
    let before = store::LogIdentity::read(paths, id)?;
    let log = match std::fs::File::open(paths.events_log(id)?) {
        Ok(log) => log,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let digest = store::RunningDigest::read(&mut std::io::Read::take(log, end))?;
    horon_agent_perf_counters::record_hash_bytes_read(digest.bytes());
    horon_agent_perf_counters::record_store_bytes_read(digest.bytes());
    horon_agent_perf_counters::record_full_source_hash(digest.bytes());
    let stamp = match (before, store::LogIdentity::read(paths, id)?) {
        (Some(before), Some(after)) if before == after && after.length == digest.bytes() => after.stamp,
        _ => String::new(),
    };
    Ok(Some(LogView { digest, stamp }))
}

impl LogView {
    /// The view of a log this process just extended to exactly `digest`, which
    /// its writer left as `file`.
    ///
    /// `None` when the writer cannot say or the file is not as long as the digest
    /// says, which means someone else touched it: the facade then reads the file
    /// instead of trusting its own arithmetic.
    pub(super) fn of_digested(digest: store::RunningDigest, file: store::LogIdentity) -> Option<Self> {
        (file.length == digest.bytes()).then_some(Self {
            digest,
            stamp: file.stamp,
        })
    }

    /// Whether `file` is what this view digested.
    pub(super) fn is_of(&self, file: Option<&store::LogIdentity>) -> bool {
        !self.stamp.is_empty() && file.is_some_and(|log| log.stamp == self.stamp)
    }

    /// Whether the log is still the file this view digested.
    pub(super) fn is_current(&self, paths: &store::SessionPaths, id: &store::SessionId) -> Result<bool> {
        Ok(self.is_of(store::LogIdentity::read(paths, id)?.as_ref()))
    }
}

/// Adopt a metadata-only tail another writer appended after `head`.
///
/// A second writer can add metadata to a session a live turn owns without
/// touching the transcript: the ambient resume marker is exactly that, and it
/// records "a resume turn was created for this request" as a `MetadataChanged`
/// event that copies the metadata the head already projects. Replaying it is a
/// no-op, so chaining this facade's events onto it preserves the conversation
/// byte for byte.
///
/// Only `MetadataChanged` qualifies. `AuxiliaryRecorded` does not: its payload
/// is a snapshot the facade would then overwrite, so adopting it would discard
/// another writer's state. A transcript event would interleave two
/// conversations. Both stay conflicts. `None` means "do not adopt".
pub(super) fn adopt_metadata_tail(
    paths: &store::SessionPaths,
    id: &store::SessionId,
    head: Option<&store::EventId>,
) -> Result<Option<store::EventId>> {
    // A facade that believes the log is empty has no prefix to extend: whatever
    // is on disk is a session it never saw, not a tail it can chain onto.
    let Some(head) = head else {
        return Ok(None);
    };
    let report = store::full_scan(paths, id)?;
    if report.damage.is_some() || !report.torn_tail.is_empty() {
        return Ok(None);
    }
    let Some(index) = report.events.iter().position(|event| &event.event_id == head) else {
        return Ok(None);
    };
    let tail = &report.events[index + 1..];
    let mut expected_parent = head.clone();
    for event in tail {
        if event.kind.as_str() != store::KnownEventKind::MetadataChanged.as_str()
            || event.parent_event_id.as_ref() != Some(&expected_parent)
        {
            return Ok(None);
        }
        expected_parent = event.event_id.clone();
    }
    Ok(tail.last().map(|event| event.event_id.clone()))
}

pub(super) fn selected(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Option<store::EventId>> {
    if explicit_flag(paths, id)? == Some(false) {
        return Ok(None);
    }
    let file = paths.session_dir(id)?.join("local-head.json");
    match std::fs::read(file) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn explicit_flag(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Option<bool>> {
    match std::fs::read(paths.session_dir(id)?.join("local-head-explicit.json")) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn explicit_selection(paths: &store::SessionPaths, id: &store::SessionId) -> Result<bool> {
    match explicit_flag(paths, id)? {
        Some(explicit) => Ok(explicit),
        None => {
            let Some(head) = selected(paths, id)? else {
                return Ok(false);
            };
            let graph = graph(paths, id)?;
            Ok(graph.heads().len() > 1 || graph.heads().first() != Some(&head))
        }
    }
}

/// Record the selected head and its intent, reporting whether a file changed.
///
/// The files are flushed but their directory entry is not: a caller that sees
/// `true` must call [`sync_local_state`] before it reports the selection.
pub(super) fn select(
    paths: &store::SessionPaths,
    id: &store::SessionId,
    head: &store::EventId,
    explicit: bool,
) -> Result<bool> {
    let directory = paths.session_dir(id)?;
    // A head is only meaningful when the selection is explicit: every reader
    // (selection, history paging, replica export) checks the flag first and
    // ignores the file when the flag says there is no selection. Recording an
    // implicit head would cost a flush per commit for a value nothing reads.
    let mut changed = false;
    let head_file = directory.join("local-head.json");
    let flag_file = directory.join("local-head-explicit.json");
    if explicit {
        changed |= publish_local_file(&head_file, head, paths.sync_mode())?;
    } else if absent(&flag_file)? && absent(&head_file)? {
        // With neither file present every reader already resolves "no explicit
        // selection": the flag defaults to false and there is no stored head to
        // fall back to. Writing `false` would add a file flush and a directory
        // flush for a value the absence already states, so a session that never
        // had an explicit head (every new session) keeps no flag file.
        return Ok(changed);
    }
    changed |= publish_local_file(&flag_file, &explicit, paths.sync_mode())?;
    Ok(changed)
}

/// Whether nothing exists at `path`, without following a link.
fn absent(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

/// How long a one-shot run's derived files wait for the next commit.
///
/// Longer than the pause between the steps of a quick turn and shorter than a
/// person would notice a long run missing from a listing.
const SHORT_RUN_PAUSE: std::time::Duration = std::time::Duration::from_millis(500);

/// How long the derived files of any other session wait for the next commit.
///
/// A turn commits several times within milliseconds of a fast tool or model, and
/// a commit that arrives while the files are written waits for them.
const TURN_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);

/// Wait until every commit this process answered has its derived files on disk.
///
/// A commit is answered once its originals are durable; the listing row and the
/// caches follow on the writer's own thread. A reader in the same process that
/// lists or summarizes sessions calls this first.
pub fn settle_derived_files() {
    super::event_pool::settle();
}

impl Session {
    /// Say that this process ends soon after the session's last commit.
    ///
    /// Only a one-shot run sets this. Its derived files wait for a pause
    /// between commits, and a run that ends before one leaves them to the next
    /// reader, which rebuilds them from the originals as it would after a crash.
    pub fn set_short_run(&mut self, on: bool) {
        self.event_state.short_run = on;
    }

    /// When this session's derived files are written.
    pub(super) fn derived_pause(&self) -> super::event_pool::Pause {
        let short = self.event_state.short_run;
        super::event_pool::Pause {
            delay: if short { SHORT_RUN_PAUSE } else { TURN_PAUSE },
            limit: super::event_pool::FILES_LIMIT,
            lapses: short,
        }
    }

    /// Digest the log as it is now, reading it only when it is not the file
    /// this facade digested last.
    pub(super) fn current_source(
        &mut self,
        paths: &store::SessionPaths,
        id: &store::SessionId,
    ) -> Result<Option<String>> {
        let known = match &self.event_state.log {
            Some(log) => log.is_current(paths, id)?,
            None => false,
        };
        if !known {
            self.event_state.log = read_log(paths, id)?.map(Box::new);
        }
        Ok(self.event_state.log.as_ref().map(|log| log.digest.hex()))
    }

    /// The length of the log [`Self::current_source`] just looked at.
    pub(super) fn current_length(&self) -> Result<usize> {
        Ok(match &self.event_state.log {
            Some(log) => usize::try_from(log.digest.bytes())?,
            None => 0,
        })
    }

    /// Keep this session in memory only: every save becomes a no-op.
    pub fn set_memory_only(&mut self, on: bool) {
        self.event_state.memory_only = on;
    }

    /// Whether saves are suppressed for this session.
    pub fn is_memory_only(&self) -> bool {
        self.event_state.memory_only
    }

    /// Opaque handle to a detached idle session writer for blocking drop off runtime workers.
    /// Re-exported as [`crate::session::IdleWriter`].
    pub(super) fn event_writer(&mut self) -> Result<Arc<Writer>> {
        let paths = self.event_state.paths.clone().map(Ok).unwrap_or_else(paths)?;
        if let Some(writer) = &self.event_state.writer {
            return Ok(Arc::clone(writer));
        }
        let writer = Writer::open(paths, store::SessionId::parse(&self.id)?)?;
        self.event_state.writer = Some(Arc::clone(&writer));
        Ok(writer)
    }

    /// Release the open OS writer handle (and its `.writer.lock` FD) when the
    /// session has no pending events or unsaved metadata edits. The next save
    /// re-opens the writer transparently.
    pub fn release_idle_writer(&mut self) -> Option<IdleWriter> {
        if self.event_state.writer.is_some()
            && self.event_state.pending.is_empty()
            && self.has_unsaved_event_changes().is_ok_and(|dirty| !dirty)
        {
            self.event_state.writer.take().map(|writer| IdleWriter { writer })
        } else {
            None
        }
    }

    /// Detach any open writer and suppress further disk writes before permanent deletion.
    pub fn detach_writer_for_delete(&mut self) -> Option<IdleWriter> {
        self.event_state.memory_only = true;
        self.event_state.writer.take().map(|writer| IdleWriter { writer })
    }

    pub(super) fn has_unsaved_event_changes(&self) -> Result<bool> {
        let current = self.event_metadata()?;
        Ok(!self.event_state.pending.is_empty()
            || self.event_state.persist_state.messages_mode != super::PersistVectorMode::Clean
            || self.event_state.persist_state.env_snapshots_mode != super::PersistVectorMode::Clean
            || self.event_state.persist_state.memory_injections_mode != super::PersistVectorMode::Clean
            || self.event_state.persist_state.replay_events_mode != super::PersistVectorMode::Clean
            || self
                .event_state
                .metadata
                .as_deref()
                .is_some_and(|metadata| &current != metadata))
    }

    /// Refuse stale/uncertain projections before provider execution or job application.
    pub fn ensure_event_current(&self) -> Result<()> {
        let paths = self.event_state.paths.clone().map(Ok).unwrap_or_else(paths)?;
        let writer = match &self.event_state.writer {
            Some(writer) => Some(Arc::clone(writer)),
            None => Writer::registered(&paths, &store::SessionId::parse(&self.id)?)?,
        };
        if let Some(writer) = writer {
            let operation = writer.try_operation()?;
            anyhow::ensure!(
                !operation.retry_required,
                store::StoreError::busy("retry the original import page")
            );
            self.ensure_original_current()
        } else {
            self.ensure_original_current()
        }
    }

    pub(super) fn ensure_original_current(&self) -> Result<()> {
        if let Some(error) = self.event_state.blocked.as_deref() {
            return Err(error.clone().into());
        }
        if let Some(paths) = &self.event_state.paths {
            let id = store::SessionId::parse(&self.id)?;
            let unchanged = match &self.event_state.log {
                Some(log) if log.is_current(paths, &id)? => Some(log.digest.hex()) == self.event_state.source_hash,
                _ => source_hash(paths, &id)? == self.event_state.source_hash,
            };
            anyhow::ensure!(
                unchanged,
                store::StoreError::invalid_request(
                    store::StoreErrorCode::SourceConflict,
                    "session originals changed; reload"
                )
            );
            if let Some(selected) = selected(paths, &id)? {
                anyhow::ensure!(
                    self.event_state.head.as_ref() == Some(&selected),
                    store::StoreError::invalid_request(
                        store::StoreErrorCode::SourceConflict,
                        "local head changed; reload"
                    )
                );
            }
        }
        Ok(())
    }

    pub fn event_generation(&self) -> Result<super::SessionGeneration> {
        let writer = self.event_state.writer.as_ref().context("session writer missing")?;
        Ok(writer.operation()?.snapshot())
    }

    pub fn invalidate_event_generation(&mut self) -> Result<()> {
        if let Some(writer) = &self.event_state.writer {
            let mut operation = writer.operation()?;
            operation.advance()?;
            self.event_state.generation = operation.snapshot().generation;
        }
        Ok(())
    }

    pub(super) fn note_event_mutation(&mut self) {
        if let Err(error) = self.invalidate_event_generation() {
            self.event_state.blocked = Some(Box::new(store::StoreError::internal(
                store::StoreErrorCode::Internal,
                error.to_string(),
            )));
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_event_preparation_hook(&mut self, hook: Box<dyn FnOnce() + Send>) -> Result<()> {
        self.event_writer()?.set_preparation_hook(hook)
    }

    pub fn event_log_path(&self) -> Result<PathBuf> {
        let paths = self.event_state.paths.clone().map(Ok).unwrap_or_else(paths)?;
        Ok(paths.events_log(&store::SessionId::parse(&self.id)?)?)
    }

    pub(super) fn load_event_path(path: &Path) -> Result<Self> {
        if path.is_file() && path.extension().is_some_and(|ext| ext == "json") {
            let bytes = std::fs::read(path)?;
            let mut session: Self = serde_json::from_slice(&bytes)?;
            store::SessionId::parse(&session.id)?;
            let canonical_name = path.file_stem().and_then(|s| s.to_str()) == Some(&session.id);
            let sessions_parent = path
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "sessions");
            if !canonical_name || !sessions_parent {
                session.event_state.external_source = Some(Box::new((path.canonicalize()?, store::sha256_hex(&bytes))));
                session.status = super::SessionStatus::Closed;
                session.last_pid = None;
                session.refresh_agent_model_overrides()?;
                session.backfill_prompt_title();
                session.reset_persist_state(false);
                session.reset_provider_messages_cache();
                session.mark_memory_profile_dirty();
                return Ok(session);
            }
        }
        let (paths, id) = if path.file_name().is_some_and(|name| name == "events.jsonl") {
            let directory = path.parent().context("event directory missing")?;
            let id = directory
                .file_name()
                .and_then(|v| v.to_str())
                .context("session id missing")?;
            (
                store::SessionPaths::new(directory.parent().context("sessions root missing")?.to_path_buf())
                    .with_sync_mode(crate::config::config().storage_sync_mode()),
                store::SessionId::parse(id)?,
            )
        } else {
            let id = path
                .file_stem()
                .and_then(|v| v.to_str())
                .context("session id missing")?;
            let root = path.parent().context("sessions root missing")?;
            (
                store::SessionPaths::new(root.canonicalize()?)
                    .with_sync_mode(crate::config::config().storage_sync_mode()),
                store::SessionId::parse(id)?,
            )
        };
        if !paths.events_log(&id)?.exists() {
            if !path.exists() {
                return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "session not found").into());
            }
            let home = paths.root().parent().context("legacy HOME missing")?;
            store::legacy::LegacySource::new(home, id.clone())?.migrate_for_runtime(&paths)?;
        }
        Self::load_events(paths, id)
    }
}

//! Session-lifetime exclusive writer. Use WriterHandle outside blocking workers.
use crate::blobs::{
    Disk, check_file, checked_file, existing_log, existing_or_new_file, io_error, log_file, verify_blob,
};
use crate::recovery::{corrupt, quarantine};
use crate::*;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, SyncSender};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendOutcome {
    Committed,
    AlreadyDurable,
}

/// An immutable sealed event and the canonical line validated for it.
pub struct PreparedRecord<'a> {
    sealed: &'a SealedEvent,
    line: Vec<u8>,
}

impl<'a> PreparedRecord<'a> {
    /// Apply the standard record validation and byte limit before writing.
    pub fn new(sealed: &'a SealedEvent) -> Result<Self, StoreError> {
        let line = encode_record_line(sealed.envelope())?;
        Ok(Self { sealed, line })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.line
    }
}

/// The session's exclusive guard, released explicitly before its handle closes.
///
/// `flock` ownership belongs to the open file description, and `fork` copies it
/// to the child. Closing only this process's handle therefore leaves the session
/// owned until that child execs or exits, which is a window a task-spawning save
/// can be inside. Releasing the description itself on drop releases it for every
/// copy at once, so a finished writer never outlives its own drop. The catalog
/// lock carries the same guard for the same reason.
pub(crate) struct WriterLock(File);

impl WriterLock {
    pub(crate) fn acquire(file: File) -> Result<Self, StoreError> {
        lock_exclusive(&file)?;
        Ok(Self(file))
    }

    pub(crate) fn file(&self) -> &File {
        &self.0
    }
}

impl Drop for WriterLock {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            eprintln!("could not release the session writer lock: {error}");
        }
    }
}

/// Blocking storage boundary. All IDs and timestamps are supplied before I/O.
/// The lock file is never unlinked or replaced, including on failed opens.
pub struct BlockingWriter {
    pub(crate) paths: SessionPaths,
    pub(crate) id: SessionId,
    lock: WriterLock,
    pub(crate) disk: Disk,
    pub(crate) state: crate::cache_state::WriterState,
    pending: Option<(EventId, Vec<u8>)>,
    // Last import page's positively acknowledged IDs, not merely complete log lines.
    pub(crate) import_acknowledged: Option<(String, Vec<String>)>,
}

pub(crate) fn lock_exclusive(file: &File) -> Result<(), StoreError> {
    lock_exclusive_named(file, "session writer")
}

/// Acquire an exclusive guard, naming the resource its Busy diagnostic is about.
///
/// The typed code stays StoreErrorCode::Busy for every caller; only the message
/// names which lock was contended, so a log reader can tell the shared catalog
/// index from a session's own writer without matching prose.
pub(crate) fn lock_exclusive_named(file: &File, owner: &str) -> Result<(), StoreError> {
    match file.try_lock() {
        Ok(()) => Ok(()),
        Err(std::fs::TryLockError::WouldBlock) => Err(StoreError::busy(format!("{owner} is already owned"))),
        Err(std::fs::TryLockError::Error(error)) => Err(io_error(error)),
    }
}

impl BlockingWriter {
    pub fn open(paths: SessionPaths, id: SessionId) -> Result<Self, StoreError> {
        Self::with_hook(paths, id, Box::new(|_| Ok(())))
    }

    pub fn with_hook(paths: SessionPaths, id: SessionId, hook: IoHook) -> Result<Self, StoreError> {
        Self::with_observation(paths, id, (hook, ReadProbe::default()))
    }

    pub(crate) fn with_observation(
        paths: SessionPaths,
        id: SessionId,
        observation: (IoHook, ReadProbe),
    ) -> Result<Self, StoreError> {
        Ok(Self::open_scanned(paths, id, observation)?.0)
    }

    /// Open the writer and hand back the log it had to read for that.
    pub(crate) fn open_scanned(
        paths: SessionPaths,
        id: SessionId,
        observation: (IoHook, ReadProbe),
    ) -> Result<(Self, Option<Arc<ScanReport>>), StoreError> {
        let mut writer = Self::lock_for_exchange(paths, id, observation)?;
        let scanned = writer.reconcile()?;
        Ok((writer, scanned))
    }

    /// Acquire the exclusive guard without reading or recovering the original log.
    ///
    /// Use `import_events` or `import_events_resuming` on this writer to validate
    /// the whole incoming page before any reconciliation or original mutation.
    ///
    /// # Errors
    /// Returns Busy for an owned writer, and path, permission or durability errors
    /// when the exclusive guard cannot be safely acquired.
    pub fn lock_for_exchange(
        paths: SessionPaths,
        id: SessionId,
        observation: (IoHook, ReadProbe),
    ) -> Result<Self, StoreError> {
        let (hook, probe) = observation;
        let mode = paths.sync_mode();
        let mut disk = Disk::new(hook, mode);
        // An existing root's entry was confirmed when it was created; flushing its
        // parent again on every open only repeated a directory flush per session.
        disk.ensure_dir(paths.root())?;
        // Canonicalizing rewrites the root, so the durability level is carried
        // over explicitly; the writer and every cache opened from these paths
        // then flush originals the same way.
        let paths = SessionPaths::new(paths.root().canonicalize()?).with_sync_mode(mode);
        let directory = paths.session_dir(&id)?;
        // The session directory's entry is what has to survive a crash; it is
        // flushed when this call creates it.
        disk.ensure_dir(&directory)?;
        let lock_path = directory.join(".writer.lock");
        let lock = existing_or_new_file(&lock_path).map_err(io_error)?;
        lock_exclusive(&lock)?;
        // Wrapped as soon as it is ours, so an error below still releases the
        // session instead of leaving it to close alone.
        let lock = WriterLock(lock);
        // The writer lock is not an original: it carries no data that has to
        // survive a crash and the operating system releases it when the process
        // dies, so it is closed over without a flush. The point stays as the
        // observable end of the acquire sequence.
        disk.hit(IoPoint::LockFileSync)?;
        let writer = Self {
            paths,
            id,
            lock,
            disk,
            state: crate::cache_state::WriterState {
                probe,
                ..Default::default()
            },
            pending: None,
            import_acknowledged: None,
        };
        Ok(writer)
    }

    /// Take the log as it is now, returning what was read when it had changed.
    fn reconcile(&mut self) -> Result<Option<Arc<ScanReport>>, StoreError> {
        // One check of the session directory covers the lock and the log.
        let directory = self.paths.session_dir(&self.id)?;
        check_file(&directory.join(".writer.lock"), &self.lock.0)?;
        if self.log_unchanged(&directory.join("events.jsonl"))? && self.state.blobs_unchanged(&self.paths, &self.id)? {
            return Ok(None);
        }
        self.state.batch_log = None;
        let report = match crate::resume_once::take(&self.paths, &self.id)? {
            Some(report) => report,
            None => Arc::new(crate::recovery::scan_observed(
                &self.paths,
                &self.id,
                &self.state.probe,
            )?),
        };
        if let Some(error) = &report.damage {
            return Err(error.clone());
        }
        if !report.torn_tail.is_empty() {
            self.dirty()?;
            quarantine(&mut self.disk, &self.paths.events_log(&self.id)?, &report)?;
        }
        self.state.replace(&report, (&self.paths, &self.id))?;
        self.state.source = crate::cache_io::Stamp::optional(&self.paths.events_log(&self.id)?)?;
        self.state.context = None;
        self.state.published_context = None;
        Ok(Some(report))
    }

    /// Whether `log` is still as this writer left it.
    ///
    /// A batch keeps the handle that was opened to see that, and appends to it.
    pub(crate) fn log_unchanged(&mut self, log: &Path) -> Result<bool, StoreError> {
        let Some(source) = self.state.source.as_ref().filter(|_| self.state.batch) else {
            return crate::cache_io::Stamp::holds(self.state.source.as_ref(), log);
        };
        match existing_log(log) {
            Ok(file) => {
                let unchanged = crate::cache_io::Stamp::of(&file.metadata()?) == *source;
                self.state.batch_log = unchanged.then_some(file);
                Ok(unchanged)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Look at the log for the batch that runs, and say which file it is.
    ///
    /// The batch's first append relies on this look, so whoever compares the
    /// answer with the log it knows needs none of its own.
    /// # Errors
    /// Returns the error that append would: a lost lock or a damaged log.
    pub fn look_at_log(&mut self) -> Result<Option<LogIdentity>, StoreError> {
        if !self.state.batch_checked {
            self.reconcile()?;
            self.state.batch_looked = self.state.batch;
        }
        Ok(self.log_identity())
    }

    pub(crate) fn pending_id(&self) -> Option<&EventId> {
        self.pending.as_ref().map(|(id, _)| id)
    }

    pub(crate) fn check_lock(&self) -> Result<(), StoreError> {
        check_file(&self.paths.session_dir(&self.id)?.join(".writer.lock"), &self.lock.0)?;
        Ok(())
    }

    pub(crate) fn dirty(&mut self) -> Result<(), StoreError> {
        let directory = self.paths.root().join(".catalog.dirty");
        let path = directory.join(self.id.as_str());
        // An unchanged marker covers every original until publication removes it.
        // One look tells whether it is still there and still the same file, and
        // comes before any work on its directory.
        if let Some(marker) = &self.state.marker
            && crate::cache_io::Stamp::holds(Some(marker), &path)?
        {
            return Ok(());
        }
        self.disk.ensure_dir(&directory)?;
        // Opened without following a link, so a replaced marker can never
        // redirect this write into another file.
        let marker = existing_or_new_file(&path)?;
        // The marker is created before the originals it covers, and a failed
        // create still refuses the append. It is not flushed: it only tells a
        // reader to rebuild sooner, and every derived file is checked against
        // the original log's stamp anyway, so a crash that loses the unflushed
        // entry costs one rebuild, never a stale cache. See
        // packages/docs-site/reference/protocol/session-store.mdx.
        self.disk.hit(IoPoint::DirtyCreated)?;
        self.state.marker = Some(crate::cache_io::Stamp::of(&marker.metadata()?));
        Ok(())
    }

    pub fn append(&mut self, sealed: &SealedEvent) -> Result<AppendOutcome, StoreError> {
        self.append_prepared(PreparedRecord::new(sealed)?)
    }

    /// Append the same immutable event and canonical bytes prepared earlier.
    pub fn append_prepared(&mut self, prepared: PreparedRecord<'_>) -> Result<AppendOutcome, StoreError> {
        let PreparedRecord { sealed, line } = prepared;
        let event = sealed.envelope();
        if event.session_id != self.id {
            return Err(corrupt("wrong session"));
        }
        let mut reserved = None;
        if let Some((id, pending)) = &self.pending
            && *pending != line
        {
            if *id == event.event_id {
                return Err(StoreError::hash_conflict(
                    "reserved event id has different content",
                    Vec::new(),
                ));
            }
            // A batch that failed partway is retried from its first event. The
            // ones before the reserved event are in the log already, so they are
            // acknowledged again and the reservation stays.
            let committed = self
                .state
                .index
                .find(&event.event_id)
                .is_some_and(|row| row.has_hash(&event.content_hash));
            if !committed {
                return Err(StoreError::busy("retry the reserved event before submitting another"));
            }
            reserved = self.pending.take();
        }
        // Reserve exact canonical bytes before any commit I/O.
        self.pending = Some((event.event_id.clone(), line));
        let result = self.commit(sealed);
        if result.is_ok() || reserved.is_some() {
            self.pending = reserved;
        }
        result
    }

    /// Confirms the log bytes a batched commit wrote but deferred.
    ///
    /// `batched` skips the per-append flush, so one commit pays one flush instead
    /// of one per event. Whoever publishes a head must call this after the last
    /// append and before that head, so a confirmed head never names an event whose
    /// bytes were not flushed. Outside a batch a successful append has already
    /// flushed and cleared the debt, so the call is a no-op there; the one case it
    /// still acts on is a non-batched append that failed at its own flush, whose
    /// pending debt stays recorded for the retry.
    /// # Errors
    /// Returns the path or I/O error of the flush. The pending debt stays recorded,
    /// so a retry flushes the same bytes instead of acknowledging them.
    pub fn flush_pending_log(&mut self) -> Result<(), StoreError> {
        if self.state.pending_log_sync {
            let file = match self.state.batch_log.take() {
                Some(file) => file,
                // Opened writable because a platform flush may be `fdatasync`.
                None => checked_file(&self.paths.events_log(&self.id)?, true)?,
            };
            let flushed = self.sync_log(&file);
            if self.state.batch {
                self.state.batch_log = Some(file);
            }
            flushed?;
        }
        if self.state.directory_owed {
            self.sync_log_directory()?;
        }
        Ok(())
    }

    /// Confirm the entry that names the log in the session directory.
    fn sync_log_directory(&mut self) -> Result<(), StoreError> {
        self.disk
            .sync_dir(&self.paths.session_dir(&self.id)?, IoPoint::LogDirectorySync)?;
        self.state.log_directory_durable = true;
        self.state.directory_owed = false;
        Ok(())
    }

    /// Flush the log and settle its pending debt.
    ///
    /// The first flush of a writer is the full one, because on Windows only
    /// that call confirms the file's name; whoever created the file may have
    /// crashed before confirming it.
    fn sync_log(&mut self, file: &File) -> Result<(), StoreError> {
        if self.state.log_file_durable {
            self.disk.sync_appended(file, IoPoint::LogFileSync)?;
        } else {
            self.disk.sync_file(file, IoPoint::LogFileSync)?;
            self.state.log_file_durable = true;
        }
        self.state.pending_log_sync = false;
        Ok(())
    }

    fn commit(&mut self, sealed: &SealedEvent) -> Result<AppendOutcome, StoreError> {
        let event = sealed.envelope();
        // Inside a batch every byte after the first check is this writer's own,
        // written under the lock it still holds, so one check covers them all.
        // The mark is down while an append runs: one that fails halfway makes
        // the next one read the log again.
        let looked = std::mem::take(&mut self.state.batch_looked);
        if !std::mem::take(&mut self.state.batch_checked) && !looked {
            self.state.batch_log = None;
            self.reconcile()?;
        }
        let existing = match self.state.check_event((&self.paths, &self.id), event) {
            Ok(existing) => existing,
            Err(error) => {
                if matches!(
                    error.code,
                    StoreErrorCode::HashConflict | StoreErrorCode::MissingDependency
                ) {
                    self.pending = None;
                }
                return Err(error);
            }
        };
        self.dirty()?;
        if let Some(reference) = &event.payload_ref {
            let path = self.paths.blob_file(&self.id, &reference.sha256)?;
            match sealed.blob() {
                Some(bytes) => self.disk.publish_blob(&path, (event, bytes))?,
                None => {
                    verify_blob(&self.paths, &self.id, event)?;
                    let blob = checked_file(&path, false)?;
                    self.disk.sync_file(&blob, IoPoint::BlobFileSync)?;
                    self.disk
                        .sync_dir(&self.paths.blobs_dir(&self.id)?, IoPoint::BlobDirectorySync)?;
                }
            }
        }
        let (mut file, created, log_path) = match self.state.batch_log.take() {
            // Its directory was checked when this batch opened it.
            Some(file) => (
                file,
                false,
                self.paths.root().join(self.id.as_str()).join("events.jsonl"),
            ),
            None => {
                let path = self.paths.events_log(&self.id)?;
                let (file, created) = log_file(&path)?;
                (file, created, path)
            }
        };
        if created {
            self.state.log_file_durable = false;
            self.disk.hit(IoPoint::LogCreated)?;
        }
        if !existing {
            self.disk.hit(IoPoint::LogWrite)?;
            // The newline is a completion marker; readers ignore the body until it exists.
            let (&newline, body) = self
                .pending
                .as_ref()
                .and_then(|(_, line)| line.split_last())
                .ok_or_else(|| corrupt("empty canonical line"))?;
            self.state.probe.append(&mut file, (&log_path, body))?;
            self.disk.hit(IoPoint::LogBodyWritten)?;
            self.state.probe.append(&mut file, (&log_path, &[newline]))?;
        }
        // One platform flush confirms both stages: the adapter maps the data and
        // the full flush to the same call on every supported OS, so a second one
        // would repeat the syscall. The point stays observable for failure
        // injection at the data boundary.
        //
        // The debt is recorded before the boundary is observed, so a failure here
        // still leaves the written bytes covered by the next flush. Inside a batch
        // that flush is deferred, so one commit pays one flush instead of one per
        // event; the batch's exit and Self::flush_pending_log both settle it.
        self.state.pending_log_sync = true;
        self.disk.hit(IoPoint::LogDataSync)?;
        if !self.state.batch {
            // Also on retries: a prior failed attempt may have created this file.
            self.sync_log(&file)?;
        }
        // The directory entry only changes when the log is created; after that
        // the name is already durable and only the file's contents move.
        if created {
            self.state.log_directory_durable = false;
        }
        if !self.state.log_directory_durable && self.state.confirm_later {
            self.state.directory_owed = true;
        } else if !self.state.log_directory_durable {
            self.sync_log_directory()?;
        } else {
            self.disk.hit(IoPoint::LogDirectorySync)?;
        }
        self.disk.hit(IoPoint::LogPublished)?;
        if self.state.batch {
            self.state.batch_log = Some(file);
        } else {
            // Closed before the log is stamped: Windows settles a file's times
            // when its writer closes it.
            drop(file);
        }
        let indexed = self.finish_original(sealed);
        self.state.batch_checked = self.state.batch && indexed;
        Ok(if existing {
            AppendOutcome::AlreadyDurable
        } else {
            AppendOutcome::Committed
        })
    }
}

type Reply = mpsc::Sender<Result<AppendOutcome, StoreError>>;
type WriterStartup = (WriterHandle, Receiver<Result<(), StoreError>>, Receiver<()>);

/// Bounded dedicated blocking thread. Startup and append return receivers, so
/// an async facade never performs filesystem work or waits on the calling turn.
/// Dropping the handle closes the queue; `finished` observes lock release.
pub struct WriterHandle {
    queue: SyncSender<(SealedEvent, Reply)>,
}

impl WriterHandle {
    pub fn spawn(paths: SessionPaths, id: SessionId) -> Result<WriterStartup, StoreError> {
        let (queue, requests) = mpsc::sync_channel::<(SealedEvent, Reply)>(1);
        let (ready, started) = mpsc::channel();
        let (finished, stopped) = mpsc::channel();
        std::thread::Builder::new()
            .name("session-writer".into())
            .spawn(move || {
                match BlockingWriter::open(paths, id) {
                    Ok(mut writer) => {
                        if ready.send(Ok(())).is_ok() {
                            for (event, reply) in requests {
                                let result = writer.append(&event);
                                if reply.send(result).is_err() {
                                    // Cancellation cannot roll back a durable original.
                                    continue;
                                }
                            }
                        }
                    }
                    Err(error) => {
                        if ready.send(Err(error)).is_err() {
                            return;
                        }
                    }
                }
                finished.send(()).unwrap_or_default();
            })?;
        Ok((Self { queue }, started, stopped))
    }

    pub fn append(&self, event: SealedEvent) -> Result<Receiver<Result<AppendOutcome, StoreError>>, StoreError> {
        let (reply, response) = mpsc::channel();
        self.queue.try_send((event, reply)).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => StoreError::busy("writer request queue is full"),
            mpsc::TrySendError::Disconnected(_) => StoreError::internal(StoreErrorCode::Io, "writer stopped"),
        })?;
        Ok(response)
    }
}

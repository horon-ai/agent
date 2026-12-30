//! Writer-local original identity index; never stores transcript payloads.
use crate::cache_io::Stamp;
use crate::index::Index;
use crate::*;
use std::borrow::Cow;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct WriterState {
    pub source: Option<Stamp>,
    pub index: Index,
    pub probe: ReadProbe,
    /// The derived context of the newest committed event, when it is hot in memory.
    pub context: Option<Box<crate::context_cache::CachedContext>>,
    /// Identity of the last `checkpoint.json` this writer published and evicted
    /// from memory, so the next commit can reload it directly instead of
    /// replaying the event log.
    pub published_context: Option<(EventId, bool, Stamp)>,
    /// Whether `context` was built for an explicitly selected head.
    pub context_selected: bool,
    pub tools: crate::cache_tools::ToolHistory,
    pub enabled: bool,
    /// Derived publication is deferred to one rebuild at the end of this batch.
    pub batch: bool,
    /// The log this batch appends to, kept open between its events.
    pub batch_log: Option<std::fs::File>,
    /// Whether every byte since this batch checked the log is its own.
    pub batch_checked: bool,
    /// Whether this batch looked at the log and has not appended yet.
    pub batch_looked: bool,
    /// The dirty marker as this writer last left it.
    pub marker: Option<Stamp>,
    pub warning: Option<StoreError>,
    pub blobs: std::collections::BTreeMap<String, Stamp>,
    /// Whether the log's directory entry has been confirmed with a flush.
    pub log_directory_durable: bool,
    /// Whether a full flush of the log itself has succeeded in this writer, so
    /// later flushes only have to confirm appended bytes.
    pub log_file_durable: bool,
    /// Log bytes were written and their flush is deferred to the batch's end.
    pub pending_log_sync: bool,
    /// Whether this batch is confirmed after it was answered, by the next
    /// [`BlockingWriter::flush_pending_log`].
    pub confirm_later: bool,
    /// The log's directory entry waits for that same call.
    pub directory_owed: bool,
}

impl BlockingWriter {
    /// Record a committed original, reporting whether the index now carries it.
    pub(crate) fn finish_original(&mut self, sealed: &SealedEvent) -> bool {
        match self.state.committed((&self.paths, &self.id), sealed.envelope()) {
            Ok(()) => {
                self.update_cache(sealed);
                true
            }
            Err(error) => {
                self.state.source = None;
                self.state.context = None;
                self.state.published_context = None;
                self.state.warning = Some(error);
                false
            }
        }
    }
    /// Opts into derived publication while preserving the originals-only writer API.
    pub fn enable_cache(&mut self, probe: ReadProbe) {
        self.state.probe = probe;
        self.state.enabled = true;
    }

    /// Last derived-publication failure. The original append remains durable.
    pub fn cache_warning(&self) -> Option<&StoreError> {
        self.state.warning.as_ref()
    }

    /// Rebuilds under this writer's already-held session lock.
    /// # Errors
    /// Returns original damage, invalid projection or cache I/O errors.
    pub fn refresh_cache(
        &mut self,
        selected: Option<&EventId>,
        probe: ReadProbe,
    ) -> Result<crate::checkpoint::RecentContext, StoreError> {
        let (context, _catalog) = self.repair_cache(selected, probe.clone(), None)?;
        context.materialize((&self.paths, &probe), Some(&self.state.index))
    }

    /// Rebuilds under this writer's already-held session lock without materializing
    /// transcript message bodies.
    /// # Errors
    /// Returns original damage, invalid projection or cache I/O errors.
    pub fn refresh_stub_cache(
        &mut self,
        selected: Option<&EventId>,
        probe: ReadProbe,
    ) -> Result<crate::checkpoint::StubContext, StoreError> {
        let (context, _catalog) = self.repair_cache(selected, probe.clone(), None)?;
        context.materialize_stub((&self.paths, &probe))
    }

    /// Runs one synchronous commit with the log flush and derived publication
    /// held back to its end.
    ///
    /// Every append inside still validates and durably commits its own original,
    /// including the reserved-byte retry, and still writes its log bytes; only the
    /// log flush, the derived checkpoint and the catalog work are deferred. One
    /// commit therefore pays one flush instead of one per event. A caller that
    /// publishes a head must call Self::flush_pending_log after the last append and
    /// before that head, so a confirmed head never names an unflushed event. A
    /// nested call leaves everything to its outer batch, and the flag is cleared on
    /// the way out even when the job fails, so a failed batch cannot mute later
    /// publications.
    /// # Errors
    /// Returns the error from `job`, or the flush error when the deferred flush
    /// fails too: an unconfirmed original outranks the job's own error.
    /// # Panics
    /// Resumes a panic from `job` after attempting the deferred flush and recording
    /// its failure in Self::cache_warning.
    pub fn batched<T, E>(
        &mut self,
        job: impl FnOnce(&mut Self) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E>
    where
        E: From<StoreError>,
    {
        self.run_batch(job, true)
    }

    /// Run `job` as [`Self::batched`] does, leaving its log bytes to be confirmed.
    ///
    /// The bytes are in the file, so a reader sees them and a crash of this
    /// process keeps them; only a power cut can still lose them. The caller owes
    /// [`Self::flush_pending_log`] before anything outside the log relies on them.
    /// The next batch of this writer pays the debt too, because a flush confirms
    /// the whole file.
    /// # Errors
    /// Returns the error from `job`. A job that fails is flushed like any other
    /// batch, and the flush error then outranks its own.
    /// # Panics
    /// Resumes a panic from `job` as [`Self::batched`] does.
    pub fn batched_ahead<T, E>(
        &mut self,
        job: impl FnOnce(&mut Self) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E>
    where
        E: From<StoreError>,
    {
        self.run_batch(job, false)
    }

    fn run_batch<T, E>(
        &mut self,
        job: impl FnOnce(&mut Self) -> std::result::Result<T, E>,
        confirm: bool,
    ) -> std::result::Result<T, E>
    where
        E: From<StoreError>,
    {
        if self.state.batch {
            return job(self);
        }
        self.state.batch = true;
        self.state.confirm_later = !confirm;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(self)));
        self.state.batch = false;
        self.state.confirm_later = false;
        // Bytes a job wrote before it failed or panicked are confirmed even when
        // the caller would confirm a successful one itself: nobody else will.
        let flushed = if confirm || !matches!(result, Ok(Ok(_))) {
            self.flush_pending_log()
        } else {
            Ok(())
        };
        self.end_batch();
        match result {
            Ok(Ok(value)) => flushed.map(|()| value).map_err(E::from),
            Ok(Err(error)) => match flushed {
                Ok(()) => Err(error),
                Err(flush) => Err(E::from(flush)),
            },
            Err(panic) => {
                // Nobody receives this failure; it is reported with the other warnings.
                if let Err(error) = flushed {
                    self.state.warning = Some(error);
                }
                std::panic::resume_unwind(panic)
            }
        }
    }

    /// Close the batch's log and remember the file it left behind.
    ///
    /// The handle closes first, because Windows settles a file's times when its
    /// writer closes it. A batch whose last append failed keeps the older stamp,
    /// so the next append reads the log again.
    fn end_batch(&mut self) {
        self.state.batch_log = None;
        self.state.batch_looked = false;
        if std::mem::take(&mut self.state.batch_checked) {
            // The handle that wrote it was verified when it was opened, so one look
            // is enough. A log that cannot be stamped is read again before the
            // next append.
            let log = self.paths.root().join(self.id.as_str()).join("events.jsonl");
            self.state.source = match std::fs::symlink_metadata(log) {
                Ok(metadata) if metadata.is_file() => Some(Stamp::of(&metadata)),
                _ => None,
            };
        }
    }

    /// Which file the log is after the last batch, or `None` when only another
    /// look can tell.
    pub fn log_identity(&self) -> Option<LogIdentity> {
        self.state.source.as_ref().map(LogIdentity::of)
    }

    /// Whether `context` still describes the whole log for this selection.
    fn context_is_current(&self, selected: Option<&EventId>) -> Result<bool, StoreError> {
        let Some(context) = &self.state.context else {
            return Ok(false);
        };
        if self.state.context_selected != selected.is_some()
            || selected.is_some_and(|head| *head != context.head)
            || self.state.index.last().is_none_or(|row| !row.is(&context.head))
        {
            return Ok(false);
        }
        if self.state.batch {
            return Ok(self.state.batch_checked);
        }
        Ok(self.state.source == Stamp::optional(&self.paths.events_log(&self.id)?)?)
    }

    /// Publishes the derived state once for the batch that just committed.
    ///
    /// Events that only extended the conversation were already carried into the
    /// cached context, so publishing them reads nothing back. Anything else — a
    /// revision, a compaction, another branch — is rebuilt from the log.
    ///
    /// The originals and the selected head are already durable, so a failure here
    /// is recorded in Self::cache_warning and left discoverable through the dirty
    /// marker instead of turning a durable commit into a failed save. A listing
    /// row deferred by catalog contention is reported the same way.
    /// # Errors
    /// Returns original damage or cache I/O errors; committed originals remain durable.
    pub fn rebuild_cache(&mut self, selected: Option<&EventId>) -> Result<(), StoreError> {
        // The published stamps must describe a log no handle is still writing.
        self.state.batch_log = None;
        let published = match self.context_is_current(selected) {
            Ok(true) => self.dirty().and_then(|()| self.publish_context(selected)),
            Ok(false) => self
                .repair_cache(selected, self.state.probe.clone(), None)
                .map(|(_context, catalog)| catalog),
            Err(error) => Err(error),
        };
        match published {
            Ok(catalog) => {
                self.evict_published_context();
                self.state.warning = match catalog {
                    crate::catalog::RowWrite::Written => None,
                    crate::catalog::RowWrite::Deferred => Some(crate::catalog::deferred_row()),
                };
                Ok(())
            }
            Err(error) => {
                self.state.context = None;
                self.state.published_context = None;
                self.state.warning = Some(error.clone());
                Err(error)
            }
        }
    }

    /// Rebuild and publish the derived files, from the log this writer `scanned`
    /// when it opened if that is still the log.
    pub(crate) fn repair_cache(
        &mut self,
        selected: Option<&EventId>,
        probe: ReadProbe,
        scanned: Option<Arc<ScanReport>>,
    ) -> Result<(crate::context_cache::CachedContext, crate::catalog::RowWrite), StoreError> {
        self.dirty()?;
        let cache = crate::checkpoint::SessionCache::new(self.paths.clone(), probe);
        let scanned = self.state.source.clone().zip(scanned);
        let rebuilt = cache.rebuild((&self.id, selected), scanned, &mut self.disk)?;
        self.state.index = rebuilt.index;
        self.state.tools = rebuilt.tools;
        self.state.context = Some(Box::new(rebuilt.context.clone()));
        self.state.published_context = None;
        self.state.context_selected = selected.is_some();
        Ok((rebuilt.context, rebuilt.catalog))
    }

    /// Evict the resident `CachedContext` once `checkpoint.json` matches the
    /// current `events.jsonl` on disk. The next commit reloads `checkpoint.json`
    /// before advancing, avoiding ~10 KiB/session of idle message copies without
    /// re-reading `events.jsonl` or rewriting `sparse-index.jsonl`.
    fn evict_published_context(&mut self) {
        if let Ok(path) = self.paths.events_log(&self.id)
            && let Ok(Some(source)) = Stamp::optional(&path)
            && let Some(context) = self.state.context.take()
        {
            self.state.published_context = Some((context.head, self.state.context_selected, source));
        }
    }

    /// Reload a previously published and evicted `checkpoint.json` directly from
    /// disk without consulting `ReadProbe` (original-log read accounting) or
    /// replaying `events.jsonl`.
    fn reload_published_context(&mut self, expected_parent: Option<&EventId>) -> Result<(), StoreError> {
        if self.state.context.is_some() {
            return Ok(());
        }
        let Some((head, selected, source)) = self.state.published_context.take() else {
            return Ok(());
        };
        if expected_parent != Some(&head) {
            return Ok(());
        }
        let dir = self.paths.session_dir(&self.id)?;
        let bytes = match std::fs::read(dir.join("checkpoint.json")) {
            Ok(bytes) => bytes,
            Err(_) => return Ok(()),
        };
        let checkpoint: crate::checkpoint::Checkpoint = match crate::cache_io::decode(&bytes) {
            Ok(checkpoint) => checkpoint,
            Err(_) => return Ok(()),
        };
        if checkpoint.version == 2
            && checkpoint.context.session_id == self.id
            && checkpoint.context.head == head
            && checkpoint.selected.is_some() == selected
            && checkpoint.source == source
        {
            self.state.context = Some(Box::new(checkpoint.context));
            self.state.context_selected = selected;
        }
        Ok(())
    }

    /// Publish the cached context without reading the log.
    fn publish_context(&mut self, selected: Option<&EventId>) -> Result<crate::catalog::RowWrite, StoreError> {
        let context = self
            .state
            .context
            .take()
            .ok_or_else(|| crate::recovery::corrupt("cached context absent"))?;
        let cache = crate::checkpoint::SessionCache::new(self.paths.clone(), self.state.probe.clone());
        let written = cache.publish((&context, selected), &mut self.state.index, &mut self.disk)?;
        self.state.context = Some(context);
        Ok(written)
    }

    /// Carry the cached context over one committed event.
    ///
    /// The result equals a replay of the whole log for an event that only
    /// extends the conversation. `false` means the event can change what came
    /// before it, or continues a head this context does not describe, and the
    /// log has to be replayed.
    fn advance(&mut self, sealed: &SealedEvent) -> Result<bool, StoreError> {
        let event = sealed.envelope();
        self.reload_published_context(event.parent_event_id.as_ref())?;
        let state = &mut self.state;
        let Some(context) = state.context.as_deref_mut() else {
            return Ok(false);
        };
        if context.head == event.event_id {
            return Ok(true);
        }
        if event.parent_event_id.as_ref() != Some(&context.head) {
            return Ok(false);
        }
        let value = match sealed.blob() {
            Some(bytes) => Cow::Owned(event.hydrate_from_blob(bytes)?.payload),
            None => Cow::Borrowed(event.payload_value()?),
        };
        match crate::projection_payload::Payload::parse(event, &value)? {
            crate::projection_payload::Payload::Appended(payload) => {
                state.tools.append(&payload.message)?;
                state.index.activate_append(&event.event_id, context.active_count)?;
                context.push(
                    &ProjectedMessage {
                        event_id: event.event_id.clone(),
                        message: payload.message,
                    },
                    event.payload_ref.is_none(),
                )?;
            }
            crate::projection_payload::Payload::Metadata(payload) => {
                // A replay drops the compaction when the route changes, which
                // brings every older message back into the active context.
                if context.compaction.is_some() {
                    let previous = context.metadata.resolve((&self.paths, &self.id), &state.probe)?;
                    if previous.model != payload.metadata.model
                        || previous.provider_key != payload.metadata.provider_key
                        || previous.route_api_method != payload.metadata.route_api_method
                    {
                        return Ok(false);
                    }
                }
                context.metadata = crate::cache_values::CachedValue::capture(
                    &payload.metadata,
                    crate::cache_values::PayloadSource {
                        record: state.index.get(&event.event_id)?.reference(),
                        field: crate::cache_values::PayloadField::Metadata,
                    },
                )?;
            }
            crate::projection_payload::Payload::Auxiliary(_) => {}
            crate::projection_payload::Payload::Created(_)
            | crate::projection_payload::Payload::Revised(_)
            | crate::projection_payload::Payload::Compacted(_)
            | crate::projection_payload::Payload::Blocked(_)
            | crate::projection_payload::Payload::Archive(_)
            | crate::projection_payload::Payload::Unknown => return Ok(false),
        }
        context.head = event.event_id.clone();
        context.activity_at = event.timestamp;
        Ok(true)
    }

    pub(crate) fn update_cache(&mut self, sealed: &SealedEvent) {
        if !self.state.enabled {
            return;
        }
        if self.state.batch {
            // The batch publishes derived state once, after its last original.
            // An event the context cannot absorb drops it, and the publication
            // then replays the log, which also reports what is wrong with it.
            if !matches!(self.advance(sealed), Ok(true)) {
                self.state.context = None;
                self.state.published_context = None;
            }
            return;
        }
        match self.publish_committed(sealed) {
            Ok(crate::catalog::RowWrite::Written) => self.state.warning = None,
            // The session's own checkpoint is durable; only the shared listing row
            // is due. It is reported, and its dirty marker stays.
            Ok(crate::catalog::RowWrite::Deferred) => {
                self.state.warning = Some(crate::catalog::deferred_row());
            }
            Err(error) => {
                self.state.warning = Some(error);
                self.state.context = None;
                self.state.published_context = None;
                // A failure after dirty removal must still leave repair discoverable.
                if let Err(error) = self.dirty() {
                    self.state.warning = Some(error);
                }
            }
        }
    }

    fn publish_committed(&mut self, sealed: &SealedEvent) -> Result<crate::catalog::RowWrite, StoreError> {
        if !self.state.context_selected && self.advance(sealed)? {
            let written = self.publish_context(None)?;
            self.evict_published_context();
            return Ok(written);
        }
        let cache = crate::checkpoint::SessionCache::new(self.paths.clone(), self.state.probe.clone());
        let rebuilt = cache.rebuild((&self.id, None), None, &mut self.disk)?;
        self.state.context = Some(Box::new(rebuilt.context));
        self.state.published_context = None;
        self.state.context_selected = false;
        self.state.index = rebuilt.index;
        self.state.tools = rebuilt.tools;
        self.evict_published_context();
        Ok(rebuilt.catalog)
    }
}

impl WriterState {
    pub fn check_event(&self, source: (&SessionPaths, &SessionId), event: &EventEnvelope) -> Result<bool, StoreError> {
        let existing = self.index.find(&event.event_id);
        if let Some(old) = existing {
            if !old.has_hash(&event.content_hash) {
                return Err(StoreError::hash_conflict(
                    "same event id has different content",
                    Vec::new(),
                ));
            }
            crate::index::at(source, old, &self.probe)?;
        }
        if let Some(parent) = &event.parent_event_id
            && !self.index.contains(parent)
        {
            return Err(StoreError::invalid_request(
                StoreErrorCode::MissingDependency,
                "parent is absent",
            ));
        }
        Ok(existing.is_some())
    }
    /// Whether the payloads the log refers to are still the files they were.
    pub fn blobs_unchanged(&self, paths: &SessionPaths, id: &SessionId) -> Result<bool, StoreError> {
        if self.blobs.is_empty() {
            return Ok(true);
        }
        // One check of the directory covers every file in it.
        let mut path = paths.blobs_dir(id)?.join("blob");
        for (hash, stamp) in &self.blobs {
            path.set_file_name(format!("{hash}.json"));
            if !Stamp::holds(Some(stamp), &path)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    pub fn replace(&mut self, report: &ScanReport, source: (&SessionPaths, &SessionId)) -> Result<(), StoreError> {
        self.index = Index::from_scanned(&report.events, &report.lengths)?;
        self.blobs.clear();
        for event in &report.events {
            if let Some(reference) = &event.payload_ref {
                self.blobs.insert(
                    reference.sha256.clone(),
                    Stamp::read(&source.0.blob_file(source.1, &reference.sha256)?)?,
                );
            }
        }
        Ok(())
    }
    pub fn committed(&mut self, source: (&SessionPaths, &SessionId), event: &EventEnvelope) -> Result<(), StoreError> {
        if !self.index.contains(&event.event_id) {
            self.index.push(event)?;
        }
        if let Some(reference) = &event.payload_ref {
            self.blobs.insert(
                reference.sha256.clone(),
                Stamp::read(&source.0.blob_file(source.1, &reference.sha256)?)?,
            );
        }
        // A batch stamps its log once, when it ends.
        if !self.batch {
            self.source = Stamp::optional(&source.0.events_log(source.1)?)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    /// A writer trusts a log whose identity and times it recorded. The flush that
    /// follows a batch must not move them, or every commit would read the log again.
    #[test]
    fn a_flush_after_the_batch_leaves_the_log_as_it_was_recorded() {
        let root = std::env::temp_dir().join(format!("horon-ahead-{}", uuid::Uuid::new_v4()));
        let paths = SessionPaths::new(root.clone());
        let id = SessionId::parse("ahead").expect("an id");
        let mut writer = BlockingWriter::open(paths, id.clone()).expect("a writer");
        writer.enable_cache(ReadProbe::default());
        let created = EventDraft::new(
            id,
            EventId::new_v4(),
            None,
            OriginId::new_v4(),
            Timestamp::UNIX_EPOCH,
            EventKind::new(KnownEventKind::SessionCreated),
            serde_json::json!({"metadata": SessionMetadata::default(), "branch_root": false}),
        )
        .seal()
        .expect("an event");
        writer
            .batched_ahead(|writer| writer.append(&created))
            .expect("the event is in the log");
        assert!(writer.state.pending_log_sync && writer.state.directory_owed);
        writer.flush_pending_log().expect("the log is confirmed");
        assert!(!writer.state.pending_log_sync && !writer.state.directory_owed);
        let log = writer.paths.events_log(&writer.id).expect("a safe path");
        assert!(writer.log_unchanged(&log).expect("the log is there"));
        drop(writer);
        std::fs::remove_dir_all(root).expect("the folder goes away");
    }
}

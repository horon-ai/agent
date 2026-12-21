use super::{Session, event_pool::Derived, event_store};
use anyhow::{Context, Result};
use horon_agent_session_store as store;
use std::io::Read;

impl Session {
    pub(super) fn flush_events(&mut self, paths: &store::SessionPaths, id: &store::SessionId) -> Result<()> {
        let writer = self
            .event_state
            .writer
            .as_ref()
            .context("session writer missing")?
            .clone();
        let events = self.event_state.pending.clone();
        let selected = events
            .last()
            .context("empty pending commit")?
            .envelope()
            .event_id
            .clone();
        let commit_paths = paths.clone();
        let commit_id = id.clone();
        let expected_prefix = self.event_state.source_hash.clone();
        let prefix_len = self.event_state.pending_base_len;
        let explicit_head = self.event_state.explicit_head;
        // Taken, so a commit that fails leaves no view of a log it may have
        // extended: the retry reads and checks the whole file.
        let known_log = self.event_state.log.take();
        let cached_head = explicit_head.then(|| selected.clone());
        let external_source = self.event_state.external_source.clone();
        let runtime = super::event_wire::LocalRuntime::capture(self);
        let confirmed_binding = self.event_state.confirmed_binding.clone();
        let log = writer.call(move |writer| {
            let digest = writer.batched(|writer| -> Result<Option<store::RunningDigest>> {
                if let Some(source) = &external_source {
                    event_store::validate_external(source)?;
                }
                // Check every line before any append; a later invalid record
                // must not leave the beginning of the batch written.
                let records = events
                    .iter()
                    .map(store::PreparedRecord::new)
                    .collect::<Result<Vec<_>, _>>()?;
                // A log that is still the file this facade digested holds exactly
                // the captured prefix, so its digest is extended by the new bytes.
                // Any other log is read and compared byte for byte, through one
                // fixed buffer.
                let mut digest = match known_log {
                    Some(log)
                        if u64::try_from(prefix_len)? == log.digest.bytes()
                            && expected_prefix.as_deref() == Some(log.digest.hex().as_str())
                            && log.is_current(&commit_paths, &commit_id)? =>
                    {
                        Some(log.digest)
                    }
                    _ => {
                        let mut opened = match std::fs::File::open(commit_paths.events_log(&commit_id)?) {
                            Ok(log) => Some(log),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                            Err(error) => return Err(error.into()),
                        };
                        validate_commit_source(
                            opened.as_mut().map(|file| file as &mut dyn Read),
                            prefix_len,
                            expected_prefix.as_deref(),
                            records.iter().map(store::PreparedRecord::as_bytes),
                        )?;
                        opened.is_none().then(store::RunningDigest::default)
                    }
                };
                for record in records {
                    if let Some(digest) = &mut digest {
                        digest.extend(record.as_bytes());
                    }
                    writer.append_prepared(record)?;
                }
                // One flush confirms every original this commit wrote, and it runs
                // before any head or binding below may name one of them: a batched
                // append defers its flush, so this is the commit's one flush.
                writer.flush_pending_log()?;
                if let Some(source) = external_source {
                    event_store::publish_local_durable(
                        &commit_paths.session_dir(&commit_id)?.join("local-explicit-source.json"),
                        &source,
                        commit_paths.sync_mode(),
                    )?;
                }
                // Selection and the runtime binding are local, durable, and never
                // exported as replica state. Their files are flushed individually
                // and the session directory once, after both.
                let runtime_changed = runtime.publish(&commit_paths, &commit_id, confirmed_binding.as_ref())?;
                let selected_changed = event_store::select(&commit_paths, &commit_id, &selected, explicit_head)?;
                if runtime_changed || selected_changed {
                    event_store::sync_local_state(&commit_paths, &commit_id)?;
                }
                Ok(digest)
            })?;
            // Stamped after the batch closed the log, so the times are final.
            Ok(digest.and_then(|digest| event_store::LogView::of_digested(digest, &commit_paths, &commit_id)))
        })?;
        // The originals are durable and the head is selected. The checkpoint and
        // the shared catalog are written once, when no commit is waiting, and
        // every reader checks them against this log until then.
        let publish = writer.defer(Derived::Store, self.derived_delay(), move |writer| {
            if let Err(error) = writer.rebuild_cache(cached_head.as_ref()) {
                crate::logging::warn(&format!(
                    "Session originals committed; derived cache needs repair: {error}"
                ));
            } else if let Some(deferred) = writer.cache_warning() {
                // After a successful rebuild the only warning left is a listing
                // row deferred because another writer held the shared catalog. Its
                // dirty marker keeps it due and the next listing publishes it, so
                // it is routine contention.
                crate::logging::debug(&format!("Session originals committed; {deferred}"));
            }
        });
        if let Err(error) = publish {
            // The commit stands: the next reader rebuilds what was not queued.
            crate::logging::warn(&format!(
                "Session originals committed; derived cache was not queued: {error}"
            ));
        }
        self.event_state.head = self.event_state.pending.last().map(|e| e.envelope().event_id.clone());
        self.event_state.log = log;
        self.event_state.source_hash = self.current_source(paths, id)?;
        self.event_state.pending.clear();
        Ok(())
    }
}

fn validate_commit_source<'a>(
    opened: Option<&mut dyn Read>,
    prefix_len: usize,
    expected_prefix: Option<&str>,
    chunks: impl IntoIterator<Item = &'a [u8]>,
) -> Result<()> {
    if let Some(log) = opened {
        validate_commit_prefix(log, prefix_len, expected_prefix)?;
        compare_reserved_tail_chunks(log, chunks)
    } else {
        // There are no reserved bytes to compare, but the captured prefix
        // (including any expected empty digest) still has to match.
        validate_commit_prefix(&mut std::io::empty(), prefix_len, expected_prefix)
    }
}

/// Hash the captured prefix of the durable log this commit is about to extend,
/// through one fixed buffer instead of a whole-file read.
///
/// Every prefix byte is still hashed and the digest is still compared with the
/// captured one, so the decision is identical; only the peak temporary
/// allocation changed, to one [`store::HASH_STREAM_BUFFER`] (64 KiB).
pub(super) fn validate_commit_prefix(
    log: &mut dyn Read,
    prefix_len: usize,
    expected_prefix: Option<&str>,
) -> Result<()> {
    let prefix_len = u64::try_from(prefix_len)?;
    let mut prefix_reader = (&mut *log).take(prefix_len);
    let prefix = store::sha256_hex_stream(&mut prefix_reader)?;
    // A log shorter than the captured prefix is truncation, and it is reported
    // before any digest comparison can call the same bytes a change.
    anyhow::ensure!(
        prefix.bytes == prefix_len,
        "SourceConflict: original prefix was truncated"
    );
    if let Some(expected) = expected_prefix {
        anyhow::ensure!(prefix.hex == expected, "SourceConflict: original prefix was changed");
    }
    Ok(())
}

fn compare_reserved_tail_chunks<'a>(log: &mut dyn Read, chunks: impl IntoIterator<Item = &'a [u8]>) -> Result<()> {
    const CONFLICT: &str = "SourceConflict: non-reserved bytes followed the captured prefix";
    let mut expected = &[][..];
    let mut chunks = chunks.into_iter();
    let mut buffer = vec![0u8; store::HASH_STREAM_BUFFER];
    loop {
        let read = match log.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        };
        let mut observed = &buffer[..read];
        while !observed.is_empty() {
            if expected.is_empty() {
                expected = chunks.next().context(CONFLICT)?;
                continue;
            }
            let n = observed.len().min(expected.len());
            anyhow::ensure!(observed[..n] == expected[..n], "{CONFLICT}");
            observed = &observed[n..];
            expected = &expected[n..];
        }
    }
}

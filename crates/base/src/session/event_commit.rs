use super::event_actor::{Publishes, SHARED_CONFIRMATION};
use super::{Session, event_pool::Derived, event_store};
use anyhow::{Context, Result};
use horon_agent_session_store as store;
use std::io::Read;

/// When a save answers its caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pace {
    /// Once everything it wrote is durable.
    Confirmed,
    /// Once its records are in the log; the writer confirms them soon after.
    Ahead,
}

impl Session {
    pub(super) fn flush_events(
        &mut self,
        paths: &store::SessionPaths,
        id: &store::SessionId,
        pace: Pace,
    ) -> Result<()> {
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
        let explicit_head = self.event_state.explicit_head;
        let cached_head = explicit_head.then(|| selected.clone());
        let external_source = self.event_state.external_source.as_deref().cloned();
        let runtime = super::event_wire::LocalRuntime::capture(self);
        let expected_row = self.event_state.expected_row.take();
        // Only the log may be ahead of its confirmation. A commit that also moves
        // the selected head or the binding answers when those are durable, unless
        // a journal row states the binding already or is being written.
        let binding_matches =
            matches!(&self.event_state.local_binding, Some(published) if published.states_same(&runtime));
        let binding_stated = expected_row.is_some() || binding_matches;
        let ahead = pace == Pace::Ahead && !explicit_head && external_source.is_none() && binding_stated;
        let skip_runtime_publish = self.event_state.binding_on_disk && expected_row.is_none() && binding_matches;
        let skip_select = !explicit_head && self.event_state.implicit_head_confirmed;
        // The row's version of the binding is known to this commit alone.
        let publishes = if expected_row.is_some() {
            Publishes::Row
        } else {
            Publishes::State
        };

        let append = {
            let (paths, id) = (paths.clone(), id.clone());
            let expected_prefix = self.event_state.source_hash.clone();
            let prefix_len = self.event_state.pending_base_len;
            let external_source = external_source.clone();
            // Taken, so a commit that fails leaves no view of a log it may have
            // extended: the retry reads and checks the whole file.
            let known_log = self.event_state.log.take();
            move |writer: &mut store::BlockingWriter| -> Result<Option<store::RunningDigest>> {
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
                            && log.is_of(writer.look_at_log()?.as_ref()) =>
                    {
                        Some(log.digest)
                    }
                    _ => {
                        let mut opened = match std::fs::File::open(paths.events_log(&id)?) {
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
                Ok(digest)
            }
        };
        let confirm = {
            let (paths, id) = (paths.clone(), id.clone());
            let confirmed_binding = self.event_state.confirmed_binding.clone();
            move |writer: &mut store::BlockingWriter| -> Result<()> {
                // One flush confirms every original this commit wrote, and it runs
                // before any head or binding below may name one of them: a batched
                // append defers its flush, so this is the commit's one flush.
                writer.flush_pending_log()?;
                if let Some(source) = &external_source {
                    event_store::publish_local_durable(
                        &paths.session_dir(&id)?.join("local-explicit-source.json"),
                        source,
                        paths.sync_mode(),
                    )?;
                }
                let stated = match expected_row.as_deref() {
                    Some((binding, row)) if row.landed() => Some(binding),
                    _ => confirmed_binding.as_deref(),
                };
                // Selection and the runtime binding are local, durable, and never
                // exported as replica state. Their files are flushed individually
                // and the session directory once, after both.
                let runtime_changed = if skip_runtime_publish {
                    false
                } else {
                    runtime.publish(&paths, &id, stated)?
                };
                let selected_changed = if skip_select {
                    false
                } else {
                    event_store::select(&paths, &id, &selected, explicit_head)?
                };
                if runtime_changed || selected_changed {
                    event_store::sync_local_state(&paths, &id)?;
                }
                Ok(())
            }
        };
        let committed = if ahead {
            writer.commit_ahead(append, (publishes, Box::new(confirm)), SHARED_CONFIRMATION)?
        } else {
            writer.commit(append, Box::new(confirm))?
        };
        if !ahead {
            self.event_state.binding_on_disk = true;
            self.event_state.implicit_head_confirmed = !explicit_head;
        } else if explicit_head {
            self.event_state.implicit_head_confirmed = false;
        }
        let log = committed
            .value
            .zip(committed.log)
            .and_then(|(digest, file)| event_store::LogView::of_digested(digest, file));
        self.event_state.unconfirmed = ahead;
        // The originals are in the log and the head is selected. The checkpoint and
        // the shared catalog are written once, when no commit is waiting, and
        // every reader checks them against this log until then.
        let publish = writer.defer(Derived::Store, self.derived_pause(), move |writer| {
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
        let known = log.as_ref().map(|log| log.digest.hex());
        self.event_state.log = log.map(Box::new);
        self.event_state.source_hash = match known {
            Some(hash) => Some(hash),
            None => self.current_source(paths, id)?,
        };
        self.event_state.pending = Vec::new();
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

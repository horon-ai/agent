use super::{Session, event_store};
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
        // Consumed before any I/O so a failed commit cannot leave the flag
        // armed for a later, unrelated commit: the next one rebuilds normally.
        let skip_cache = std::mem::take(&mut self.event_state.skip_cache_once) && self.event_state.defer_final_cache;
        let external_source = self.event_state.external_source.clone();
        let runtime = super::event_wire::LocalRuntime::capture(self);
        let confirmed_binding = self.event_state.confirmed_binding.clone();
        writer.call(move |writer| {
            writer.batched(|writer| -> Result<()> {
                if let Some(source) = &external_source {
                    event_store::validate_external(source)?;
                }
                // Check every line before any append; a later invalid record
                // must not leave the beginning of the batch written.
                let records = events
                    .iter()
                    .map(store::PreparedRecord::new)
                    .collect::<Result<Vec<_>, _>>()?;
                // Validation streams the log through one fixed buffer instead of
                // reading it whole: the same bytes are hashed and compared, but the
                // peak temporary allocation no longer follows the log size.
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
                for record in records {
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
                // One derived rebuild for the whole commit: every original above is
                // durable and the head is already selected, so the checkpoint and the
                // shared catalog are published once here instead of once per event.
                //
                // A one-shot run leaves the final commit's rebuild to the next
                // reader. Every reader validates the cached stamp against this log,
                // so the untouched cache is refused and rebuilt there; the write
                // this saves is the one nobody reads before the process exits.
                let cached_head = explicit_head.then_some(selected.clone());
                if !skip_cache {
                    if let Err(error) = writer.rebuild_cache(cached_head.as_ref()) {
                        crate::logging::warn(&format!(
                            "Session originals committed; derived cache needs repair: {error}"
                        ));
                    } else if let Some(deferred) = writer.cache_warning() {
                        // After a successful rebuild the only warning left is a
                        // listing row deferred because another writer held the
                        // shared catalog. Its dirty marker keeps it due and the
                        // next listing publishes it, so it is routine contention.
                        crate::logging::debug(&format!("Session originals committed; {deferred}"));
                    }
                }
                Ok(())
            })
        })?;
        self.event_state.head = self.event_state.pending.last().map(|e| e.envelope().event_id.clone());
        self.event_state.source_hash = event_store::source_hash(paths, id)?;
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

/// Stream-compare the bytes after the captured prefix against the bytes this
/// commit would write.
///
/// The durable tail must be a prefix of `intended`: an exact copy, which the
/// retry adopts, or a partial write this commit completes. A tail that runs past
/// `intended`, or differs inside it, is a source conflict and the log is left
/// alone. The comparison buffer is one [`store::HASH_STREAM_BUFFER`], and it is
/// taken after the prefix hash released its own, so the two never coexist.
#[cfg(test)]
pub(super) fn compare_reserved_tail(log: &mut dyn Read, intended: &[u8]) -> Result<()> {
    compare_reserved_tail_chunks(log, std::iter::once(intended))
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

#[cfg(test)]
mod prepared_tail_tests {
    use super::*;

    #[test]
    fn compares_partial_and_complete_tails_across_record_and_buffer_boundaries() {
        let line: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
        let chunks = [
            &line[..1],
            &line[1..65_533],
            &[][..],
            &line[65_533..100_000],
            &line[100_000..],
        ];
        for len in [0, 1, 65_532, 65_533, 65_536, 100_001, line.len()] {
            assert!(compare_reserved_tail_chunks(&mut &line[..len], chunks).is_ok());
        }
    }

    #[test]
    fn refuses_data_that_differs_or_extends_past_all_prepared_records() {
        let chunks = [b"one\n".as_slice(), b"two\n".as_slice()];
        for mut tail in [b"one\nTwo\n".as_slice(), b"one\ntwo\nX", b"X"] {
            let error = compare_reserved_tail_chunks(&mut tail, chunks).expect_err("unreserved tail");
            assert_eq!(
                error.to_string(),
                "SourceConflict: non-reserved bytes followed the captured prefix"
            );
        }
    }
}

#[cfg(test)]
mod commit_source_tests {
    use super::{store, validate_commit_source};

    #[test]
    fn missing_log_still_validates_the_captured_prefix() {
        let empty_digest = store::sha256_hex(b"");
        let other_digest = store::sha256_hex(b"x");
        assert!(validate_commit_source(None, 0, None, [b"record\n".as_slice()]).is_ok());
        assert!(validate_commit_source(None, 0, Some(&empty_digest), [b"record\n".as_slice()]).is_ok());
        let truncated =
            validate_commit_source(None, 1, None, [b"record\n".as_slice()]).expect_err("prefix was removed");
        assert_eq!(truncated.to_string(), "SourceConflict: original prefix was truncated");
        let changed = validate_commit_source(None, 0, Some(&other_digest), [b"record\n".as_slice()])
            .expect_err("prefix digest changed");
        assert_eq!(changed.to_string(), "SourceConflict: original prefix was changed");
    }

    #[test]
    fn opened_log_still_compares_reserved_bytes() {
        let intended = b"record\n";
        let mut partial = b"rec".as_slice();
        assert!(validate_commit_source(Some(&mut partial), 0, None, [intended.as_slice()]).is_ok());
        let mut unrelated = b"recZ".as_slice();
        let error =
            validate_commit_source(Some(&mut unrelated), 0, None, [intended.as_slice()]).expect_err("unrelated bytes");
        assert_eq!(
            error.to_string(),
            "SourceConflict: non-reserved bytes followed the captured prefix"
        );
    }
}

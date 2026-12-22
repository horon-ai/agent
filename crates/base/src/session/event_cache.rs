//! Rebuildable auxiliary cache; messages always come from SessionCache's bounded representation.
use super::{Session, event_actor::Writer, event_pool::Derived, event_store};
use anyhow::{Context, Result};
use horon_agent_session_store as store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The largest canonical record the facade keeps. A larger record is rebuilt from the event
/// log instead, so the auxiliary original is never truncated to fit a cache.
const FACADE_LIMIT: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Record {
    head: store::EventId,
    source_stamp: String,
    source_hash: String,
    active_start: usize,
    explicit_head: bool,
    prefix_usage: Option<crate::protocol::TokenUsageTotals>,
    prefix_visible: usize,
    compaction_executable: bool,
    tools: super::event_tools::ToolChain,
    auxiliary: Value,
}

/// The identity of the event log's file, or `None` when it does not exist yet.
pub(super) fn log_stamp(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Option<String>> {
    Ok(log_identity(paths, id)?.map(|(stamp, _length)| stamp))
}

/// The identity of the event log's file and its length, from one look at it.
pub(super) fn log_identity(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Option<(String, u64)>> {
    let meta = match std::fs::metadata(paths.events_log(id)?) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // Fixed-width decimal fields keep the stamp's length a function of the file's state alone.
    // The facade embeds this string in a record with a byte budget, so a clock or a log size that
    // happens to change its digit count must not move the publish decision at the limit.
    // Comparison is plain string equality, so padding changes no meaning.
    let stamp = horon_agent_platform::fs::file_stamp(&meta);
    let identity = format!(
        "{}:{}:{:012}:{}:{:09}:{}:{:09}",
        stamp.device,
        stamp.inode,
        meta.len(),
        stamp.modified.0,
        stamp.modified.1,
        stamp.changed.0,
        stamp.changed.1
    );
    Ok(Some((identity, meta.len())))
}

fn stamp(paths: &store::SessionPaths, id: &store::SessionId) -> Result<String> {
    log_stamp(paths, id)?.context("session log missing")
}

/// UTF-8 bytes of every string in `value`, which bounds its canonical JSON text from below:
/// string contents are copied verbatim and escapes only add bytes. Walking the value allocates
/// nothing, so a payload past the limit is rejected before any serialization happens.
fn string_bytes(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len(),
        Value::Array(items) => items.iter().map(string_bytes).sum(),
        Value::Object(map) => map.values().map(string_bytes).sum(),
        _ => 0,
    }
}

/// The auxiliary is the record's only unbounded field; the rest are identifiers, counters and a
/// tool chain of ids. Its string bytes are therefore a lower bound for the whole record, which
/// is enough to reject an oversized one before it is serialized.
fn record_of(
    session: &Session,
    paths: &store::SessionPaths,
    id: &store::SessionId,
    auxiliary: Value,
) -> Result<Record> {
    Ok(Record {
        head: session.event_state.head.clone().context("cache head missing")?,
        source_stamp: stamp(paths, id)?,
        source_hash: session.event_state.source_hash.clone().context("source hash missing")?,
        active_start: session.event_state.active_start,
        explicit_head: session.event_state.explicit_head,
        prefix_usage: session.event_state.prefix_usage,
        prefix_visible: session.event_state.prefix_visible,
        compaction_executable: session.event_state.compaction_executable,
        tools: session.event_state.tools.clone(),
        auxiliary,
    })
}

fn remove_file(file: &Path) -> Result<()> {
    match std::fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

// Per-thread counts of the two decisions the oversized path makes, so a test can prove the record
// was rejected by the string bound before serialization instead of trusting a wall-clock reading.
// The canonical-pass count alone cannot guard that: it stays zero whether the early bound or the
// counted length rejected the record, so the early bound could be deleted without a failure.
#[cfg(test)]
thread_local! {
    static CANONICAL_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EARLY_REJECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_canonical_pass() {
    CANONICAL_PASSES.with(|passes| passes.set(passes.get() + 1));
}

#[cfg(test)]
fn note_early_rejection() {
    EARLY_REJECTIONS.with(|rejections| rejections.set(rejections.get() + 1));
}

/// Length of the record's canonical JSON without building it: the same bytes, counted through a
/// sink instead of a `String`. Field order does not change the total length, so this equals
/// `canonical_json` of the same record. A record that cannot serialize surfaces as an error, so a
/// malformed auxiliary fails the publish instead of looking like an empty record.
fn serialized_len<T: serde::Serialize>(value: &T) -> Result<usize> {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buffer.len());
            Ok(buffer.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value).context("facade record cannot be serialized")?;
    Ok(counter.0)
}

/// Drops a derived cache file that no longer describes this session, so a record that grew past
/// the limit is not left behind as a stale entry for the state it used to hold.
fn drop_cache(session: &Session, file: PathBuf) -> Result<()> {
    write_beside(session, move || remove_file(&file))
}

/// Write the facade file after the caller has moved on.
///
/// The file is derived and names the log it describes, so a reader refuses one
/// that is late and the turn has no reason to wait for it.
fn write_beside(session: &Session, write: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
    let Some(writer) = &session.event_state.writer else {
        return write();
    };
    writer.defer(Derived::Facade, session.derived_pause(), move |_| {
        if let Err(error) = write() {
            crate::logging::warn(&format!("Session committed; auxiliary cache needs repair: {error}"));
        }
    })
}

pub(super) fn publish(session: &Session) -> Result<()> {
    if session.persist_state.transcript_stripped || session.event_state.auxiliary_stripped {
        return Ok(());
    }
    let paths = session
        .event_state
        .paths
        .clone()
        .context("cache session paths missing")?;
    let id = store::SessionId::parse(&session.id)?;
    let file = paths.session_dir(&id)?.join("facade-cache.json");
    let auxiliary = session.auxiliary_value();
    // Large auxiliary originals remain queryable; never truncate them into a cache.
    if string_bytes(&auxiliary) > FACADE_LIMIT {
        #[cfg(test)]
        note_early_rejection();
        return drop_cache(session, file);
    }
    let record = record_of(session, &paths, &id, auxiliary)?;
    // Counting the bytes walks the record but allocates no copy of it, so an oversized payload
    // costs a scan and never the megabyte string plus value tree it would have become.
    if serialized_len(&record)? > FACADE_LIMIT {
        return drop_cache(session, file);
    }
    let payload = serde_json::to_value(record)?;
    #[cfg(test)]
    note_canonical_pass();
    let bytes = store::canonical_json(&payload)?;
    if bytes.len() > FACADE_LIMIT {
        return drop_cache(session, file);
    }
    let encoded = json!({"payload":payload,"sha256":store::sha256_hex(bytes.as_bytes())});
    write_beside(session, move || event_store::publish_local_derived(&file, &encoded))
}

/// The session as its record and checkpoint hold it.
///
/// `None` when they do not describe the log as it is now, or when another
/// process owns the session and has not written them yet.
pub(super) fn restore(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Option<Session>> {
    restore_inner(paths, id, true)
}

pub(super) fn restore_startup_stub(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Option<Session>> {
    restore_inner(paths, id, false)
}

fn restore_inner(
    paths: &store::SessionPaths,
    id: &store::SessionId,
    include_transcript: bool,
) -> Result<Option<Session>> {
    let path = paths.session_dir(id)?.join("facade-cache.json");
    let bytes = match std::fs::read(path) {
        Ok(bytes) if bytes.len() <= 2 * 1024 * 1024 => bytes,
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    let Some(payload) = value.get("payload") else {
        return Ok(None);
    };
    if value["sha256"].as_str() != Some(&store::sha256_hex(store::canonical_json(payload)?.as_bytes())) {
        return Ok(None);
    }
    let Ok(record) = serde_json::from_value::<Record>(payload.clone()) else {
        return Ok(None);
    };
    if record.source_stamp != stamp(paths, id)?
        || event_store::selected(paths, id)?.is_some_and(|head| head != record.head)
    {
        return Ok(None);
    }
    // The durable flag carries the selection intent: choosing the current head explicitly
    // changes only that flag, so a cached payload must never restore a stale value.
    let explicit_head = event_store::explicit_flag(paths, id)?.unwrap_or(record.explicit_head);
    let selected = explicit_head.then_some(&record.head);
    let cache = store::checkpoint::SessionCache::new(paths.clone(), store::ReadProbe::default());
    let (head, metadata, compaction, tail, active_count) = if include_transcript {
        let recent = match cache.recent(id, selected) {
            Ok(recent) => recent,
            Err(error) if error.code == store::StoreErrorCode::Busy => {
                let Some(writer) = Writer::registered(paths, id)? else {
                    return Ok(None);
                };
                let selected = selected.cloned();
                writer.call(move |writer| Ok(writer.refresh_cache(selected.as_ref(), store::ReadProbe::default())?))?
            }
            Err(error) => return Err(error.into()),
        };
        let active_count = recent.tail.len();
        (
            recent.head,
            recent.metadata,
            recent.compaction,
            Some(recent.tail),
            active_count,
        )
    } else {
        let stub = match cache.stub_context(id, selected) {
            Ok(stub) => stub,
            Err(error) if error.code == store::StoreErrorCode::Busy => {
                let Some(writer) = Writer::registered(paths, id)? else {
                    return Ok(None);
                };
                let selected = selected.cloned();
                writer.call(move |writer| {
                    Ok(writer.refresh_stub_cache(selected.as_ref(), store::ReadProbe::default())?)
                })?
            }
            Err(error) => return Err(error.into()),
        };
        (stub.head, stub.metadata, stub.compaction, None, stub.active_count)
    };
    if head != record.head {
        return Ok(None);
    }
    let source_metadata = metadata.clone();
    let mut value = serde_json::to_value(&metadata)?;
    let object = value.as_object_mut().context("invalid metadata")?;
    object.remove("legacy_extensions");
    object.extend(metadata.legacy_extensions);
    object.insert("id".into(), json!(id.as_str()));
    let messages_json = match &tail {
        Some(tail) => json!(tail.iter().map(|m| &m.message).collect::<Vec<_>>()),
        None => json!([]),
    };
    object.insert("messages".into(), messages_json);
    for key in [
        "env_snapshots",
        "memory_injections",
        "replay_events",
        "pruned_tool_results",
        "stream_rule_ledger",
        "compaction",
        "is_debug",
    ] {
        if let Some(value) = record.auxiliary.get(key) {
            object.insert(key.into(), value.clone());
        }
    }
    object.insert("status".into(), json!(super::SessionStatus::Closed));
    object.insert("last_pid".into(), Value::Null);
    object.insert("last_active_at".into(), Value::Null);
    let mut session: Session = serde_json::from_value(value)?;
    if let Some((_, payload)) = &compaction {
        session.restore_event_compaction(payload, (record.active_start, record.active_start + active_count));
    }
    session.event_state = event_store::EventState {
        source_metadata: Some(source_metadata),
        paths: Some(paths.clone()),
        bound_id: Some(id.as_str().into()),
        head: Some(record.head),
        source_hash: Some(record.source_hash),
        active_start: record.active_start,
        explicit_head,
        prefix_usage: record.prefix_usage,
        prefix_visible: record.prefix_visible,
        compaction_executable: record.compaction_executable,
        tools: record.tools,
        auxiliary: json!({"compaction":session.compaction}),
        ..Default::default()
    };
    session.event_state.identity = Some(session.route_identity());
    let binding = session.restore_local_runtime(paths, id)?;
    session.event_state.confirmed_binding = binding.journal().cloned();
    session.event_state.local_binding = Some(super::event_wire::LocalRuntime::capture(&session));
    session.refresh_agent_model_overrides()?;
    session.event_state.metadata = Some(session.event_metadata()?);
    session.reset_persist_state(true);
    session.reset_provider_messages_cache();
    session.mark_memory_profile_dirty();
    session.event_state.auxiliary_digest = Some(store::sha256_hex(
        store::canonical_json(&session.auxiliary_value())?.as_bytes(),
    ));
    Ok(Some(session))
}

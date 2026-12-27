//! Per-session acknowledgement of durable writes. A completed turn and a close
//! or compaction flush can overlap, so they share one asynchronous cursor lock.
use super::{
    ProjectIdentity, RetainItem, SESSION_STATES, SessionMemoryContext, hindsight, mnemopi, redact, session_key_for,
};
use crate::config::{Config, HindsightRetainMode, MemoryBackendKind};
use anyhow::Result;
/// Position in the original session history, including any compacted prefix.
#[derive(Debug, Clone)]
pub struct RetentionEntry {
    pub position: usize,
    pub role: &'static str,
    pub text: String,
}

#[derive(Debug, Default)]
pub(super) struct Cursor {
    turns: usize,
    retry: Vec<RetentionEntry>,
    acknowledged: usize,
    selection_boundary: usize,
}

impl Cursor {
    pub(super) fn after(position: usize) -> Self {
        Self {
            acknowledged: position,
            selection_boundary: position,
            ..Self::default()
        }
    }
}

/// What asked for a flush.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flush {
    /// A finished turn: waits for the configured number of turns.
    Turn,
    /// A close or a compaction: writes what is left, then consolidates.
    Close,
    /// `/memory sync`: writes what is left; the command consolidates itself.
    Sync,
}

struct Pending {
    backend: MemoryBackendKind,
    cadence: usize,
    previous: Option<tokio::sync::oneshot::Receiver<()>>,
    finished: tokio::sync::oneshot::Sender<()>,
    cursor: std::sync::Arc<tokio::sync::Mutex<Cursor>>,
}

impl Pending {
    fn capture(ctx: &SessionMemoryContext, config: &Config) -> Option<Self> {
        if ctx.is_subagent() || ctx.ephemeral {
            return None;
        }
        let backend = ctx.effective_backend(config);
        let cadence = match backend {
            MemoryBackendKind::Mnemopi if config.mnemopi.auto_retain => config.mnemopi.retain_every_n_turns,
            MemoryBackendKind::Hindsight if config.hindsight.auto_retain => config.hindsight.retain_every_n_turns,
            _ => return None,
        };
        Some(Self::queue(ctx, backend, cadence))
    }

    /// Take the next place in line for the session's one retention cursor.
    fn queue(ctx: &SessionMemoryContext, backend: MemoryBackendKind, cadence: usize) -> Self {
        let mut states = SESSION_STATES.lock().unwrap_or_else(|e| e.into_inner());
        let state = states.entry(session_key_for(ctx, backend)).or_default();
        let (finished, wait) = tokio::sync::oneshot::channel();
        Self {
            backend,
            cadence,
            previous: state.pending_flush.replace(wait),
            finished,
            cursor: state.retention.clone(),
        }
    }
}

pub async fn on_turn_end(ctx: &SessionMemoryContext, config: &Config, entries: &[RetentionEntry]) {
    if let Some(pending) = Pending::capture(ctx, config) {
        flush_in_background(pending, ctx, config, entries, Flush::Turn).await;
    }
}

pub async fn on_session_end_or_compaction(ctx: &SessionMemoryContext, config: &Config, entries: &[RetentionEntry]) {
    if let Some(pending) = Pending::capture(ctx, config) {
        flush_in_background(pending, ctx, config, entries, Flush::Close).await;
    }
}

/// Capture the current cursor before a caller releases or switches the session.
pub fn pending_session_flush(
    ctx: SessionMemoryContext,
    config: &Config,
    entries: Vec<RetentionEntry>,
) -> impl Future<Output = ()> + Send + '_ {
    let pending = Pending::capture(&ctx, config);
    async move {
        if let Some(pending) = pending {
            flush_in_background(pending, &ctx, config, &entries, Flush::Close).await;
        }
    }
}

/// Write what the session has not retained yet, for `/memory sync`. Returns how
/// many messages were written, so asking twice stores the conversation once.
pub(super) async fn sync(ctx: &SessionMemoryContext, config: &Config, entries: &[RetentionEntry]) -> Result<usize> {
    if ctx.is_subagent() || ctx.ephemeral {
        return Ok(0);
    }
    let pending = Pending::queue(ctx, ctx.effective_backend(config), 1);
    flush(pending, ctx, config, entries, Flush::Sync).await
}

/// A flush nobody waits for an answer from: the entries stay queued for a retry.
async fn flush_in_background(
    pending: Pending,
    ctx: &SessionMemoryContext,
    config: &Config,
    entries: &[RetentionEntry],
    kind: Flush,
) {
    let backend = pending.backend;
    if let Err(err) = flush(pending, ctx, config, entries, kind).await {
        crate::logging::warn(&format!("{backend} auto-retain failed: {err}"));
    }
}

async fn flush(
    pending: Pending,
    ctx: &SessionMemoryContext,
    config: &Config,
    entries: &[RetentionEntry],
    kind: Flush,
) -> Result<usize> {
    let Pending {
        backend,
        cadence,
        previous,
        finished: _finished,
        cursor,
    } = pending;
    // A compaction snapshot is captured synchronously and polled later. A newer
    // close may already see a shortened transcript when its task runs first.
    if let Some(previous) = previous {
        // Dropping the preceding completion sender releases the next writer.
        let _completion = previous.await;
    }
    let mut cursor = cursor.lock().await;
    let mut retry = std::mem::take(&mut cursor.retry);
    let entries = if retry.is_empty() {
        entries
    } else {
        if let Some(first) = entries.first() {
            retry.truncate(retry.partition_point(|entry| entry.position < first.position));
        }
        retry.extend_from_slice(entries);
        retry.as_slice()
    };
    if entries.is_empty() {
        return Ok(0);
    }
    let boundary = entries.partition_point(|entry| entry.position < cursor.selection_boundary);
    let next = entries.partition_point(|entry| entry.position < cursor.acknowledged);
    if next == entries.len() {
        drop(cursor);
        if kind == Flush::Close && backend == MemoryBackendKind::Mnemopi {
            let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
            consolidate(&identity, config).await;
        }
        return Ok(0);
    }
    if kind == Flush::Turn && retry.is_empty() {
        cursor.turns = cursor.turns.saturating_add(1);
        if cursor.turns < cadence.max(1) {
            return Ok(0);
        }
    }
    let start = if backend == MemoryBackendKind::Hindsight {
        match config.hindsight.retain_mode {
            HindsightRetainMode::LastTurn => entries[next..]
                .iter()
                .rposition(|entry| entry.role == "user")
                .map_or(next, |i| next + i),
            HindsightRetainMode::FullSession => {
                let overlap = config.hindsight.retain_overlap_turns;
                if overlap == 0 {
                    next
                } else {
                    entries[boundary..next]
                        .iter()
                        .enumerate()
                        .rev()
                        .filter(|(_, entry)| entry.role == "user")
                        .nth(overlap - 1)
                        .map_or(boundary, |(i, _)| boundary + i)
                }
            }
        }
    } else {
        next
    };
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    if let Err(err) = retain(ctx, config, backend, &identity, &entries[start..]).await {
        cursor.retry = entries[start..].to_vec();
        return Err(err);
    }
    cursor.acknowledged = entries[entries.len() - 1].position.saturating_add(1);
    cursor.turns = 0;
    drop(cursor);
    if backend == MemoryBackendKind::Mnemopi && kind == Flush::Close {
        consolidate(&identity, config).await;
    }
    Ok(entries.len() - next)
}

async fn consolidate(identity: &ProjectIdentity, config: &Config) {
    if let Ok(banks) = mnemopi::schema::ResolvedMnemopiBanks::resolve(identity, &config.mnemopi)
        && let Err(err) = mnemopi::consolidate::run_sleep_consolidation(&banks, &config.mnemopi).await
    {
        crate::logging::debug(&format!("mnemopi consolidation failed: {err}"));
    }
}

async fn retain(
    ctx: &SessionMemoryContext,
    config: &Config,
    backend: MemoryBackendKind,
    identity: &ProjectIdentity,
    entries: &[RetentionEntry],
) -> Result<()> {
    let mut text = String::new();
    for entry in entries {
        let role = entry.role;
        let clean = redact::strip_memory_protocol_tags(&entry.text);
        if !clean.trim().is_empty() {
            text.push_str(role);
            text.push_str(": ");
            text.push_str(&clean);
            text.push_str("\n\n");
        }
    }
    if text.is_empty() {
        return Ok(());
    }
    let mut item = RetainItem {
        content: text,
        context: None,
        tags: Vec::new(),
        scope: None,
        veracity: None,
    };
    if backend == MemoryBackendKind::Mnemopi {
        item.context = Some("auto_retain".into());
        item.tags.push("conversation".into());
        item.veracity = Some("stated".into());
        let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(identity, &config.mnemopi)?;
        mnemopi::store::retain_items(&banks, &config.mnemopi, ctx.effective_session_id(), &[item], 0).await?;
    } else {
        item.context = Some(config.hindsight.retain_context.clone());
        item.tags.clone_from(&config.hindsight.conversation_tags);
        hindsight::enqueue_items(identity, &config.hindsight, &[item])?;
        let identity = identity.clone();
        let config = config.hindsight.clone();
        tokio::spawn(async move {
            if let Err(err) = hindsight::drain_pending(&identity, &config).await {
                crate::logging::debug(&format!("hindsight outbox drain failed: {err}"));
            }
        });
    }
    Ok(())
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod retention_tests;

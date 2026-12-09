//! Unified pluggable memory backend runtime (`off`, `sharpshooter`, `mnemopi`,
//! `local`, `hindsight`, plus Horon's built-in `wiki` compatibility mode).
//!
//! Manages per-session state keyed by `(horon_home, effective_session_id)` so
//! subagents (`parent_id.is_some()`) share their root parent's memory bank,
//! recall snapshot, and mutation notifications without spawning duplicate
//! background pipelines.

pub mod bank;
pub mod hindsight;
pub mod llm;
pub mod local;
pub mod mnemopi;
pub mod redact;
pub mod sharpshooter;
pub mod types;

pub use bank::ProjectIdentity;
pub use types::{
    MNEMOPI_RECALL_PREVIEW_CHARS, MemoryCommandReply, MemoryEditOutcome, RecallHit, RetainItem, SessionMemoryContext,
    clip_recall_preview,
};

use crate::config::{Config, MemoryBackendKind};
use anyhow::{Result, bail};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Default, Clone)]
struct SessionMemoryState {
    started: bool,
    first_turn_recall_done: bool,
    first_turn_recall_block: Option<String>,
    recalled_ids: HashSet<String>,
    pending_recall_changes: Vec<String>,
    user_turns_since_retain: usize,
    last_retained_message_count: usize,
    cached_mental_models: Vec<hindsight::client::MentalModelRecord>,
    mental_models_loaded: bool,
    last_injected_payload: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SessionKey {
    horon_home: PathBuf,
    session_id: String,
}

static SESSION_STATES: LazyLock<Mutex<HashMap<SessionKey, SessionMemoryState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static SUBAGENT_ALIASES: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static SESSION_CONTEXTS: LazyLock<Mutex<HashMap<String, SessionMemoryContext>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Register or update a session's active memory context so tools and `read memory://`
/// resolve the session's runtime backend override, enable flag, and protocol mode.
pub fn register_session_context(ctx: SessionMemoryContext) {
    if let Some(parent) = ctx.parent_session_id.as_deref().filter(|s| !s.trim().is_empty()) {
        register_subagent_alias(&ctx.session_id, parent);
    }
    if let Ok(mut map) = SESSION_CONTEXTS.lock() {
        map.insert(ctx.session_id.clone(), ctx);
    }
}

/// Remove a closed session's registered memory context.
pub fn unregister_session_context(session_id: &str) {
    if let Ok(mut map) = SESSION_CONTEXTS.lock() {
        map.remove(session_id);
    }
}

/// Look up the effective [`SessionMemoryContext`] for a tool invocation.
pub fn session_context_for_tool(
    session_id: &str,
    parent_session_id: Option<&str>,
    working_dir: Option<&str>,
) -> SessionMemoryContext {
    let lookup_id = parent_session_id
        .filter(|s| !s.trim().is_empty())
        .map(resolve_root_session_id)
        .unwrap_or_else(|| resolve_root_session_id(session_id));
    if let Ok(map) = SESSION_CONTEXTS.lock()
        && let Some(found) = map.get(&lookup_id).or_else(|| map.get(session_id))
    {
        let mut ctx = found.clone();
        if ctx.working_dir.is_none()
            && let Some(dir) = working_dir
        {
            ctx.working_dir = Some(dir.to_string());
        }
        return ctx;
    }
    let is_protocol_mode = match std::env::var("HORON_AGENT_PROTOCOL_MODE") {
        Ok(v) => matches!(v.trim().to_ascii_lowercase().as_str(), "acp" | "rpc"),
        Err(_) => false,
    };
    SessionMemoryContext {
        session_id: session_id.to_string(),
        parent_session_id: parent_session_id.map(ToString::to_string),
        working_dir: working_dir.map(ToString::to_string),
        is_protocol_mode,
        memory_enabled: crate::config::config().features.memory,
        backend_override: None,
        ephemeral: false,
    }
}

fn session_key_for(ctx: &SessionMemoryContext) -> SessionKey {
    let horon_home = crate::storage::horon_agent_dir().unwrap_or_else(|_| PathBuf::from("."));
    let effective = resolve_root_session_id(ctx.effective_session_id());
    SessionKey {
        horon_home,
        session_id: effective,
    }
}

/// Register a child subagent session so memory reads/writes alias its root parent.
pub fn register_subagent_alias(child_session_id: &str, parent_session_id: &str) {
    let root = resolve_root_session_id(parent_session_id);
    if let Ok(mut map) = SUBAGENT_ALIASES.lock() {
        map.insert(child_session_id.to_string(), root);
    }
}

pub fn resolve_root_session_id(session_id: &str) -> String {
    let Ok(map) = SUBAGENT_ALIASES.lock() else {
        return session_id.to_string();
    };
    let mut current = session_id.to_string();
    let mut visited = HashSet::new();
    while let Some(parent) = map.get(&current) {
        if !visited.insert(current.clone()) {
            break;
        }
        current = parent.clone();
    }
    current
}

/// Start background backend tasks for a main session (no-op for subagents or ephemeral runs).
pub fn start_session(ctx: &SessionMemoryContext, config: &Config) {
    if ctx.is_subagent() {
        if let Some(parent) = ctx.parent_session_id.as_deref() {
            register_subagent_alias(&ctx.session_id, parent);
        }
        return;
    }
    let backend = ctx.effective_backend(config);
    let key = session_key_for(ctx);
    let already_started = {
        let mut map = SESSION_STATES.lock().unwrap_or_else(|p| p.into_inner());
        let state = map.entry(key.clone()).or_default();
        if state.started {
            true
        } else {
            state.started = true;
            false
        }
    };
    if already_started || ctx.ephemeral {
        return;
    }
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    match backend {
        MemoryBackendKind::Sharpshooter => {
            sharpshooter::ensure_scheduler_started(&identity, &config.sharpshooter);
        }
        MemoryBackendKind::Local => {
            local::spawn_startup_pipeline(identity, config.memories.clone(), ctx.session_id.clone());
        }
        MemoryBackendKind::Mnemopi => {
            if let Ok(banks) = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi) {
                let cfg = config.mnemopi.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        if let Err(err) = mnemopi::consolidate::run_sleep_consolidation(&banks, &cfg).await {
                            crate::logging::debug(&format!("mnemopi::start_session sleep consolidation failed: {err}"));
                        }
                    });
                }
            }
        }
        MemoryBackendKind::Hindsight => {
            let cfg = config.hindsight.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    if let Ok(models) = hindsight::bootstrap_session(&identity, &cfg).await
                        && let Ok(mut map) = SESSION_STATES.lock()
                    {
                        let state = map.entry(key).or_default();
                        state.cached_mental_models = models;
                        state.mental_models_loaded = true;
                    }
                });
            }
        }
        MemoryBackendKind::Off | MemoryBackendKind::Wiki => {}
    }
}

/// Build the developer/system instructions injected for a pluggable backend.
///
/// Returns `None` for `Off` and `Wiki` (`Wiki` keeps Horon's existing prompt path).
pub fn build_developer_instructions(ctx: &SessionMemoryContext, config: &Config) -> Option<String> {
    let backend = ctx.effective_backend(config);
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    let key = session_key_for(ctx);
    let payload = match backend {
        MemoryBackendKind::Off | MemoryBackendKind::Wiki => None,
        MemoryBackendKind::Sharpshooter => sharpshooter::build_developer_instructions(&identity, &config.sharpshooter),
        MemoryBackendKind::Local => local::build_developer_instructions(&identity, &config.memories),
        MemoryBackendKind::Mnemopi => {
            let mut out = mnemopi::developer_instructions().to_string();
            if let Ok(map) = SESSION_STATES.lock()
                && let Some(state) = map.get(&key)
                && let Some(block) = state.first_turn_recall_block.as_deref()
            {
                out.push_str("\n\n");
                out.push_str(block);
            }
            Some(out)
        }
        MemoryBackendKind::Hindsight => {
            let (models, recall_block) = match SESSION_STATES.lock() {
                Ok(map) => map
                    .get(&key)
                    .map(|s| (s.cached_mental_models.clone(), s.first_turn_recall_block.clone()))
                    .unwrap_or_else(|| (Vec::new(), None)),
                Err(_) => (Vec::new(), None),
            };
            let mut out = hindsight::developer_instructions(&models, &config.hindsight);
            if let Some(block) = recall_block {
                out.push_str("\n\n");
                out.push_str(&block);
            }
            Some(out)
        }
    };
    if let Ok(mut map) = SESSION_STATES.lock() {
        map.entry(key).or_default().last_injected_payload = payload.clone();
    }
    payload
}

/// Execute first-turn auto-recall (pinned for prompt cache stability) and drain any
/// pending `<memory-recall-changes>` system reminder from mid-session `memory_edit`.
///
/// Returns `(Option<recalled_block_with_count>, Option<system_reminder>)`.
pub async fn prepare_turn_memory(
    ctx: &SessionMemoryContext,
    config: &Config,
    user_query: &str,
) -> (Option<(String, usize, Vec<String>)>, Option<String>) {
    let backend = ctx.effective_backend(config);
    let key = session_key_for(ctx);

    let pending_reminder = {
        let mut map = SESSION_STATES.lock().unwrap_or_else(|p| p.into_inner());
        let state = map.entry(key.clone()).or_default();
        if state.pending_recall_changes.is_empty() {
            None
        } else {
            let notices = std::mem::take(&mut state.pending_recall_changes);
            Some(format!(
                "<memory-recall-changes>\nPreviously recalled memories were modified during this session:\n{}\n</memory-recall-changes>",
                notices.join("\n")
            ))
        }
    };

    if ctx.is_subagent() {
        return (None, pending_reminder);
    }

    let already_recalled = match SESSION_STATES.lock() {
        Ok(map) => map.get(&key).map(|s| s.first_turn_recall_done).unwrap_or(false),
        Err(_) => false,
    };
    if already_recalled {
        return (None, pending_reminder);
    }

    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    let recalled = match backend {
        MemoryBackendKind::Mnemopi if config.mnemopi.auto_recall => {
            if let Ok(banks) = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi) {
                let res = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    mnemopi::recall::recall(&banks, &config.mnemopi, ctx.effective_session_id(), user_query, None),
                )
                .await;
                if let Ok(Ok(hits)) = res
                    && let Some(block) =
                        mnemopi::format_recalled_memories_block(&hits, config.mnemopi.injection_token_limit)
                {
                    let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
                    Some((block, hits.len(), ids))
                } else {
                    None
                }
            } else {
                None
            }
        }
        MemoryBackendKind::Hindsight if config.hindsight.auto_recall => {
            // Ensure mental models are loaded before first turn if not already populated.
            let need_mm = config.hindsight.mental_models_enabled
                && match SESSION_STATES.lock() {
                    Ok(map) => map.get(&key).map(|s| !s.mental_models_loaded).unwrap_or(true),
                    Err(_) => true,
                };
            if need_mm
                && let Ok(Ok(models)) = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    hindsight::bootstrap_session(&identity, &config.hindsight),
                )
                .await
                && let Ok(mut map) = SESSION_STATES.lock()
            {
                let st = map.entry(key.clone()).or_default();
                st.cached_mental_models = models;
                st.mental_models_loaded = true;
            }
            let res = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                hindsight::recall(&identity, &config.hindsight, user_query),
            )
            .await;
            if let Ok(Ok(hits)) = res
                && let Some(block) = hindsight::format_recalled_memories_block(&hits)
            {
                let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
                Some((block, hits.len(), ids))
            } else {
                None
            }
        }
        _ => None,
    };

    if matches!(backend, MemoryBackendKind::Mnemopi | MemoryBackendKind::Hindsight) {
        let mut map = SESSION_STATES.lock().unwrap_or_else(|p| p.into_inner());
        let state = map.entry(key).or_default();
        state.first_turn_recall_done = true;
        if let Some((ref block, _, ref ids)) = recalled {
            state.first_turn_recall_block = Some(block.clone());
            state.recalled_ids.extend(ids.iter().cloned());
        }
    }

    (recalled, pending_reminder)
}

/// Restore a persisted first-turn recall block (e.g. when resuming a saved session) so
/// auto-recall does not fire a second time and invalidate the provider prompt cache.
pub fn seed_persisted_recall(ctx: &SessionMemoryContext, block: String, ids: Vec<String>) {
    let key = session_key_for(ctx);
    let mut map = SESSION_STATES.lock().unwrap_or_else(|p| p.into_inner());
    let state = map.entry(key).or_default();
    state.first_turn_recall_done = true;
    state.first_turn_recall_block = Some(block);
    state.recalled_ids.extend(ids);
}

/// Record user prompt arrival (drives `sharpshooter` non-blocking delta extraction).
pub fn on_user_prompt(
    ctx: &SessionMemoryContext,
    config: &Config,
    current_prompt: &str,
    previous_user: Option<&str>,
    previous_assistant: Option<&str>,
) {
    if ctx.is_subagent() {
        return;
    }
    if ctx.effective_backend(config) == MemoryBackendKind::Sharpshooter {
        let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
        sharpshooter::ensure_scheduler_started(&identity, &config.sharpshooter);
        sharpshooter::spawn_prompt_extraction(
            identity,
            ctx.session_id.clone(),
            config.sharpshooter.clone(),
            current_prompt.to_string(),
            previous_user.map(ToString::to_string),
            previous_assistant.map(ToString::to_string),
        );
    }
}

/// Hook called after each completed assistant turn (drives periodic `auto_retain`).
pub async fn on_turn_end(ctx: &SessionMemoryContext, config: &Config, transcript_messages: &[(String, String)]) {
    if ctx.is_subagent() || ctx.ephemeral {
        return;
    }
    let backend = ctx.effective_backend(config);
    let key = session_key_for(ctx);
    let (should_retain, since_idx) = {
        let mut map = SESSION_STATES.lock().unwrap_or_else(|p| p.into_inner());
        let state = map.entry(key.clone()).or_default();
        state.user_turns_since_retain = state.user_turns_since_retain.saturating_add(1);
        let cadence = match backend {
            MemoryBackendKind::Mnemopi if config.mnemopi.auto_retain => config.mnemopi.retain_every_n_turns.max(1),
            MemoryBackendKind::Hindsight if config.hindsight.auto_retain => {
                config.hindsight.retain_every_n_turns.max(1)
            }
            _ => return,
        };
        if state.user_turns_since_retain >= cadence {
            state.user_turns_since_retain = 0;
            let start = state.last_retained_message_count.min(transcript_messages.len());
            state.last_retained_message_count = transcript_messages.len();
            (true, start)
        } else {
            (false, 0)
        }
    };
    if !should_retain {
        return;
    }
    retain_transcript_slice(ctx, config, &transcript_messages[since_idx..]).await;
}

/// Hook called before compaction or at session end to flush any unretained turns.
pub async fn on_session_end_or_compaction(
    ctx: &SessionMemoryContext,
    config: &Config,
    transcript_messages: &[(String, String)],
) {
    if ctx.is_subagent() || ctx.ephemeral {
        return;
    }
    let backend = ctx.effective_backend(config);
    let key = session_key_for(ctx);
    let slice_start = {
        let mut map = SESSION_STATES.lock().unwrap_or_else(|p| p.into_inner());
        let state = map.entry(key).or_default();
        let start = state.last_retained_message_count.min(transcript_messages.len());
        state.last_retained_message_count = transcript_messages.len();
        state.user_turns_since_retain = 0;
        start
    };
    match backend {
        MemoryBackendKind::Mnemopi if config.mnemopi.auto_retain => {
            retain_transcript_slice(ctx, config, &transcript_messages[slice_start..]).await;
            let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
            if let Ok(banks) = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi)
                && let Err(err) = mnemopi::consolidate::run_sleep_consolidation(&banks, &config.mnemopi).await
            {
                crate::logging::debug(&format!("mnemopi::session_end consolidation failed: {err}"));
            }
        }
        MemoryBackendKind::Hindsight if config.hindsight.auto_retain => {
            retain_transcript_slice(ctx, config, &transcript_messages[slice_start..]).await;
            let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
            if let Err(err) = hindsight::flush_for_clear(&identity, &config.hindsight).await {
                crate::logging::debug(&format!("hindsight::session_end flush failed: {err}"));
            }
        }
        _ => {}
    }
}

async fn retain_transcript_slice(ctx: &SessionMemoryContext, config: &Config, slice: &[(String, String)]) {
    if slice.is_empty() {
        return;
    }
    let mut text = String::new();
    for (role, body) in slice {
        let clean = redact::strip_memory_protocol_tags(body);
        if !clean.is_empty() {
            text.push_str(&format!("{role}: {clean}\n\n"));
        }
    }
    if text.trim().is_empty() {
        return;
    }
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    match ctx.effective_backend(config) {
        MemoryBackendKind::Mnemopi => {
            if let Ok(banks) = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi) {
                let item = RetainItem {
                    content: text,
                    context: Some("auto_retain".to_string()),
                    tags: vec!["conversation".to_string()],
                    scope: None,
                    veracity: Some("stated".to_string()),
                };
                if let Err(err) =
                    mnemopi::store::retain_items(&banks, &config.mnemopi, ctx.effective_session_id(), &[item], 0).await
                {
                    crate::logging::debug(&format!("mnemopi::auto_retain failed: {err}"));
                }
            }
        }
        MemoryBackendKind::Hindsight => {
            let item = RetainItem {
                content: text,
                context: Some(config.hindsight.retain_context.clone()),
                tags: config.hindsight.conversation_tags.clone(),
                scope: None,
                veracity: None,
            };
            if let Err(err) = hindsight::retain_items(&identity, &config.hindsight, &[item]).await {
                crate::logging::debug(&format!("hindsight::auto_retain failed: {err}"));
            }
        }
        _ => {}
    }
}

/// Tool dispatch: `retain`.
pub async fn tool_retain(
    ctx: &SessionMemoryContext,
    config: &Config,
    items: &[RetainItem],
) -> Result<serde_json::Value> {
    let backend = ctx.effective_backend(config);
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    match backend {
        MemoryBackendKind::Mnemopi => {
            let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi)?;
            let ids =
                mnemopi::store::retain_items(&banks, &config.mnemopi, ctx.effective_session_id(), items, 0).await?;
            Ok(json!({ "backend": "mnemopi", "retained": ids.len(), "ids": ids }))
        }
        MemoryBackendKind::Hindsight => {
            let (ids, drain) = hindsight::retain_items(&identity, &config.hindsight, items).await?;
            Ok(json!({
                "backend": "hindsight",
                "enqueued": ids.len(),
                "ids": ids,
                "sent": drain.sent,
                "pending_remaining": drain.pending_remaining,
            }))
        }
        other => bail!("`retain` is not available for the '{other}' memory backend."),
    }
}

/// Tool dispatch: `recall`.
pub async fn tool_recall(
    ctx: &SessionMemoryContext,
    config: &Config,
    query: &str,
    limit: Option<usize>,
) -> Result<Vec<RecallHit>> {
    let backend = ctx.effective_backend(config);
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    match backend {
        MemoryBackendKind::Mnemopi => {
            let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi)?;
            mnemopi::recall::recall(&banks, &config.mnemopi, ctx.effective_session_id(), query, limit).await
        }
        MemoryBackendKind::Hindsight => {
            let mut hits = hindsight::recall(&identity, &config.hindsight, query).await?;
            if let Some(max) = limit {
                hits.truncate(max);
            }
            Ok(hits)
        }
        other => bail!("`recall` is not available for the '{other}' memory backend."),
    }
}

/// Tool dispatch: `reflect`.
pub async fn tool_reflect(
    ctx: &SessionMemoryContext,
    config: &Config,
    query: &str,
    context: Option<&str>,
) -> Result<String> {
    let backend = ctx.effective_backend(config);
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    match backend {
        MemoryBackendKind::Mnemopi => {
            let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi)?;
            let (answer, _) =
                mnemopi::reflect(&banks, &config.mnemopi, ctx.effective_session_id(), query, context).await?;
            Ok(answer)
        }
        MemoryBackendKind::Hindsight => hindsight::reflect(&identity, &config.hindsight, query, context).await,
        other => bail!("`reflect` is not available for the '{other}' memory backend."),
    }
}

/// Tool dispatch: `memory_edit` (Mnemopi only; tracks changes to previously recalled IDs).
pub async fn tool_memory_edit(
    ctx: &SessionMemoryContext,
    config: &Config,
    id: &str,
    op: &str,
    content: Option<&str>,
    tags: Option<&[String]>,
    veracity: Option<&str>,
    reason: Option<&str>,
) -> Result<MemoryEditOutcome> {
    let backend = ctx.effective_backend(config);
    if backend != MemoryBackendKind::Mnemopi {
        bail!("`memory_edit` is only available for the 'mnemopi' backend (active: '{backend}').");
    }
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi)?;
    let mut outcome = mnemopi::store::edit_memory(
        &banks,
        &config.mnemopi,
        ctx.effective_session_id(),
        id,
        op,
        content,
        tags,
        veracity,
        reason,
    )
    .await?;

    if outcome.status == "ok" {
        let key = session_key_for(ctx);
        if let Ok(mut map) = SESSION_STATES.lock()
            && let Some(state) = map.get_mut(&key)
            && state.recalled_ids.contains(id)
        {
            outcome.affected_recalled_snapshot = true;
            state
                .pending_recall_changes
                .push(format!("- [{id}] {} ({})", outcome.op, outcome.message));
        }
    }
    Ok(outcome)
}

/// Tool dispatch: `learn` lesson persistence for `local`, `mnemopi`, and `hindsight`.
pub async fn tool_learn_lesson(
    ctx: &SessionMemoryContext,
    config: &Config,
    lesson: &str,
    context: Option<&str>,
    scope: Option<&str>,
) -> Result<serde_json::Value> {
    let backend = ctx.effective_backend(config);
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    match backend {
        MemoryBackendKind::Local => {
            let (path, count) = local::record_learned_lesson(&identity, lesson, context)?;
            Ok(json!({
                "backend": "local",
                "path": path,
                "learned_entries": count,
            }))
        }
        MemoryBackendKind::Mnemopi => {
            let item = RetainItem {
                content: lesson.to_string(),
                context: context.map(ToString::to_string),
                tags: vec!["lesson".to_string()],
                scope: scope.map(ToString::to_string),
                veracity: Some("stated".to_string()),
            };
            tool_retain(ctx, config, &[item]).await
        }
        MemoryBackendKind::Hindsight => {
            let item = RetainItem {
                content: lesson.to_string(),
                context: context.map(ToString::to_string),
                tags: vec!["lesson".to_string()],
                scope: scope.map(ToString::to_string),
                veracity: None,
            };
            tool_retain(ctx, config, &[item]).await
        }
        other => bail!("`learn` is not available for the '{other}' memory backend."),
    }
}

/// Route `read memory://...` for non-Wiki backends.
pub fn read_memory_url(ctx: &SessionMemoryContext, config: &Config, target: &str) -> Result<String> {
    let backend = ctx.effective_backend(config);
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    match backend {
        MemoryBackendKind::Off => bail!("Memory backend is off for this session."),
        MemoryBackendKind::Local => local::read_memory_url(&identity, target),
        MemoryBackendKind::Mnemopi => {
            let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi)?;
            mnemopi::store::read_memory_url(&banks, target)
        }
        MemoryBackendKind::Hindsight => {
            bail!(
                "HINDSIGHT_UNADDRESSABLE: Hindsight memories cannot be read via `memory://<id>` URLs. Use the `recall` or `reflect` tool instead."
            )
        }
        MemoryBackendKind::Sharpshooter => sharpshooter::read_memory_url(&identity, target),
        MemoryBackendKind::Wiki => bail!("Wiki memory URLs are handled by the wiki reader."),
    }
}

/// Execute omp `/memory` subcommands (`view`, `stats`, `diagnose`, `queue`, `sync`,
/// `enqueue`, `rebuild`, `clear`, `reset`, `mm ...`).
pub async fn handle_slash_command(
    ctx: &SessionMemoryContext,
    config: &Config,
    args: &[String],
    transcript_for_sync: Option<&str>,
) -> Result<MemoryCommandReply> {
    let backend = ctx.effective_backend(config);
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    let key = session_key_for(ctx);
    let cmd = args
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "view".to_string());

    match cmd.as_str() {
        "view" => {
            let payload = build_developer_instructions(ctx, config).or_else(|| match SESSION_STATES.lock() {
                Ok(m) => m.get(&key).and_then(|s| s.last_injected_payload.clone()),
                Err(_) => None,
            });
            match payload.filter(|p| !p.trim().is_empty()) {
                Some(text) => Ok(MemoryCommandReply::ok(
                    json!({ "backend": backend.as_str(), "payload": text }),
                    text,
                )),
                None => Ok(MemoryCommandReply::ok(
                    json!({ "backend": backend.as_str(), "payload": null }),
                    "Memory payload is empty (memory backend off, disabled, or no memory available).",
                )),
            }
        }
        "stats" => match backend {
            MemoryBackendKind::Off => Ok(MemoryCommandReply::ok(
                json!({ "backend": "off" }),
                "Memory backend is off — there is nothing to show.",
            )),
            MemoryBackendKind::Sharpshooter => sharpshooter::stats(&identity),
            MemoryBackendKind::Local => local::stats(&identity),
            MemoryBackendKind::Mnemopi => mnemopi::stats(&identity, &config.mnemopi),
            MemoryBackendKind::Hindsight => hindsight::stats(&identity, &config.hindsight).await,
            MemoryBackendKind::Wiki => Ok(MemoryCommandReply::ok(
                json!({ "backend": "wiki" }),
                "Memory stats is not available for the wiki backend via `/memory stats`; use `horon memory stats`.",
            )),
        },
        "diagnose" => match backend {
            MemoryBackendKind::Off => Ok(MemoryCommandReply::ok(
                json!({ "backend": "off" }),
                "Memory backend is off — there is nothing to show.",
            )),
            MemoryBackendKind::Sharpshooter => sharpshooter::diagnose(&identity, &config.sharpshooter),
            MemoryBackendKind::Local => local::diagnose(&identity),
            MemoryBackendKind::Mnemopi => mnemopi::diagnose(&identity, &config.mnemopi, ctx.effective_session_id()),
            MemoryBackendKind::Hindsight => hindsight::diagnose(&identity, &config.hindsight).await,
            MemoryBackendKind::Wiki => Ok(MemoryCommandReply::ok(
                json!({ "backend": "wiki", "sidecar_enabled": config.agents.memory_sidecar_enabled }),
                format!(
                    "Wiki memory backend active (sidecar_enabled={}).",
                    config.agents.memory_sidecar_enabled
                ),
            )),
        },
        "queue" => match backend {
            MemoryBackendKind::Sharpshooter => sharpshooter::queue_preview(&identity),
            other => Ok(MemoryCommandReply::ok(
                json!({ "backend": other.as_str(), "available": false }),
                format!("Memory queue is not available for the {} backend.", other.as_str()),
            )),
        },
        "sync" | "enqueue" | "rebuild" => {
            let is_rebuild = cmd == "rebuild";
            match backend {
                MemoryBackendKind::Off => Ok(MemoryCommandReply::ok(
                    json!({ "backend": "off" }),
                    "Memory backend is off — there is nothing to sync.",
                )),
                MemoryBackendKind::Sharpshooter => sharpshooter::sync_now(&identity, &config.sharpshooter).await,
                MemoryBackendKind::Local => {
                    local::sync_now(&identity, &config.memories, Some(&ctx.session_id), is_rebuild).await
                }
                MemoryBackendKind::Mnemopi => {
                    mnemopi::sync_now(
                        &identity,
                        &config.mnemopi,
                        ctx.effective_session_id(),
                        transcript_for_sync,
                    )
                    .await
                }
                MemoryBackendKind::Hindsight => {
                    hindsight::sync_now(&identity, &config.hindsight, transcript_for_sync).await
                }
                MemoryBackendKind::Wiki => Ok(MemoryCommandReply::ok(
                    json!({ "backend": "wiki" }),
                    "Use `/memory extract` for the wiki backend.",
                )),
            }
        }
        "clear" | "reset" => {
            let reply = match backend {
                MemoryBackendKind::Off => {
                    MemoryCommandReply::ok(json!({ "backend": "off" }), "Memory backend is off — nothing to clear.")
                }
                MemoryBackendKind::Sharpshooter => sharpshooter::clear(&identity)?,
                MemoryBackendKind::Local => local::clear(&identity)?,
                MemoryBackendKind::Mnemopi => mnemopi::clear(&identity, &config.mnemopi)?,
                MemoryBackendKind::Hindsight => {
                    let drain_sent = match hindsight::flush_for_clear(&identity, &config.hindsight).await {
                        Ok(d) => d.sent,
                        Err(err) => {
                            crate::logging::warn(&format!("hindsight::clear outbox flush failed: {err}"));
                            0
                        }
                    };
                    MemoryCommandReply::ok(
                        json!({
                            "backend": "hindsight",
                            "local_cache_cleared": true,
                            "remote_bank_preserved": true,
                            "outbox_flushed": drain_sent,
                        }),
                        "Flushed pending Hindsight outbox and cleared local session memory cache (remote bank preserved).",
                    )
                    .with_refresh()
                }
                MemoryBackendKind::Wiki => {
                    crate::memory::clear_pending_memory(&ctx.session_id);
                    crate::memory::clear_injected_memories(&ctx.session_id);
                    MemoryCommandReply::ok(
                        json!({ "backend": "wiki", "cleared": true }),
                        "Cleared pending wiki memory state for this session.",
                    )
                    .with_refresh()
                }
            };
            if let Ok(mut map) = SESSION_STATES.lock() {
                map.remove(&key);
            }
            Ok(reply)
        }
        "mm" => {
            if backend != MemoryBackendKind::Hindsight {
                return Ok(MemoryCommandReply::ok(
                    json!({ "backend": backend.as_str(), "active": false }),
                    "Hindsight backend is not active for this session.",
                ));
            }
            if ctx.is_protocol_mode {
                return Ok(MemoryCommandReply::ok(
                    json!({ "backend": "hindsight", "supported_in_protocol": false }),
                    "Mental model management (`/memory mm`) is not supported in ACP/RPC mode.",
                ));
            }
            let scope = hindsight::HindsightBankScope::resolve(&identity, &config.hindsight);
            let api = hindsight::client::HindsightApi::from_config(&config.hindsight);
            let (reply, updated_models) =
                hindsight::mental_models::handle_mm_command(&api, &scope, &config.hindsight, &args[1..]).await?;
            if let Some(models) = updated_models
                && let Ok(mut map) = SESSION_STATES.lock()
            {
                let state = map.entry(key).or_default();
                state.cached_mental_models = models;
                state.mental_models_loaded = true;
            }
            Ok(reply)
        }
        other => bail!(
            "Unknown `/memory` subcommand '{other}'. Supported: view, stats, diagnose, queue, sync, enqueue, rebuild, clear, reset, mm, backend, status, on, off, toggle, extract"
        ),
    }
}

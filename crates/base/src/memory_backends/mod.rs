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
    MNEMOPI_RECALL_PREVIEW_CHARS, MemoryCommandReply, MemoryEditOutcome, MemoryEditRequest, RecallHit, RetainItem,
    SessionMemoryContext, clip_recall_preview,
};

use crate::config::{Config, MemoryBackendKind};
use anyhow::{Result, bail};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Default)]
struct SessionMemoryState {
    started: bool,
    pending_flush: Option<tokio::sync::oneshot::Receiver<()>>,
    first_turn_recall_done: bool,
    selected_mid_session: bool,
    first_turn_recall_block: Option<String>,
    recalled_ids: HashSet<String>,
    pending_recall_changes: Vec<String>,
    retention: std::sync::Arc<tokio::sync::Mutex<retention::Cursor>>,
    cached_mental_models: Vec<hindsight::client::MentalModelRecord>,
    mental_models_loaded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SessionKey {
    horon_home: PathBuf,
    session_id: String,
    backend: MemoryBackendKind,
    working_dir: Option<String>,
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
    let ctx = SESSION_CONTEXTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(session_id);
    if let Some(ctx) = ctx
        && ctx.effective_backend(crate::config::config()) == MemoryBackendKind::Sharpshooter
    {
        sharpshooter::end_session(
            &ProjectIdentity::from_working_dir(ctx.working_dir.as_deref()),
            session_id,
        );
    }
    if let Ok(mut aliases) = SUBAGENT_ALIASES.lock() {
        aliases.retain(|child, parent| child != session_id && parent != session_id);
    }
    let home = crate::storage::horon_agent_dir().unwrap_or_else(|_| PathBuf::from("."));
    if let Ok(mut states) = SESSION_STATES.lock() {
        states.retain(|key, _| key.session_id != session_id || key.horon_home != home);
    }
}

/// Begin a new backend selection at the current end of the conversation. Earlier
/// turns may have been entered while memory was off or while using another store.
pub fn reset_session_memory(ctx: &SessionMemoryContext, config: &Config, position: usize) {
    let backend = ctx.effective_backend(config);
    let key = session_key_for(ctx, backend);
    let mut states = SESSION_STATES.lock().unwrap_or_else(|p| p.into_inner());
    states.retain(|k, _| k.session_id != key.session_id || k.horon_home != key.horon_home);
    if backend.is_pluggable() {
        let state = states.entry(key).or_default();
        state.selected_mid_session = true;
        state.retention = std::sync::Arc::new(tokio::sync::Mutex::new(retention::Cursor::after(position)));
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

fn session_key_for(ctx: &SessionMemoryContext, backend: MemoryBackendKind) -> SessionKey {
    let horon_home = crate::storage::horon_agent_dir().unwrap_or_else(|_| PathBuf::from("."));
    let effective = resolve_root_session_id(ctx.effective_session_id());
    SessionKey {
        horon_home,
        session_id: effective,
        backend,
        working_dir: ctx.working_dir.clone(),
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
    let Some(first_parent) = map.get(session_id) else {
        return session_id.to_string();
    };
    let mut visited = HashSet::new();
    visited.insert(session_id.to_string());
    let mut current = first_parent.clone();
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
    if !backend.is_pluggable() || ctx.ephemeral {
        return;
    }
    let key = session_key_for(ctx, backend);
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
    if already_started {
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
                        && let Some(state) = map.get_mut(&key)
                    {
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
    match backend {
        MemoryBackendKind::Off | MemoryBackendKind::Wiki => None,
        MemoryBackendKind::Sharpshooter => {
            let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
            sharpshooter::build_developer_instructions(&identity, &config.sharpshooter)
        }
        MemoryBackendKind::Local => {
            let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
            local::build_developer_instructions(&identity, &config.memories)
        }
        MemoryBackendKind::Mnemopi => {
            let key = session_key_for(ctx, backend);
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
            let key = session_key_for(ctx, backend);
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
    }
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
    prepare_turn_memory_with_context(ctx, config, user_query, |_| None).await
}

/// Build optional history only for the first recall, after checking backend and session policy.
pub async fn prepare_turn_memory_with_context(
    ctx: &SessionMemoryContext,
    config: &Config,
    user_query: &str,
    recent_context: impl FnOnce(usize) -> Option<String>,
) -> (Option<(String, usize, Vec<String>)>, Option<String>) {
    let backend = ctx.effective_backend(config);
    if ctx.is_subagent()
        || ctx.ephemeral
        || !matches!(backend, MemoryBackendKind::Mnemopi | MemoryBackendKind::Hindsight)
    {
        return (None, None);
    }
    let key = session_key_for(ctx, backend);
    let (pending_reminder, done, switched) = {
        let mut map = SESSION_STATES.lock().unwrap_or_else(|p| p.into_inner());
        let state = map.entry(key.clone()).or_default();
        let reminder = if state.pending_recall_changes.is_empty() {
            None
        } else {
            let notices = std::mem::take(&mut state.pending_recall_changes);
            Some(format!(
                "<memory-recall-changes>\nPreviously recalled memories were modified during this session:\n{}\n</memory-recall-changes>",
                notices.join("\n")
            ))
        };
        (reminder, state.first_turn_recall_done, state.selected_mid_session)
    };
    if done {
        return (None, pending_reminder);
    }
    let context_turns = match backend {
        MemoryBackendKind::Mnemopi if config.mnemopi.auto_recall => config.mnemopi.recall_context_turns,
        MemoryBackendKind::Hindsight if config.hindsight.auto_recall => config.hindsight.recall_context_turns,
        _ => return (None, pending_reminder),
    };
    let history = if !switched && context_turns > 1 {
        recent_context(context_turns)
    } else {
        None
    };
    let user_query = history.as_deref().unwrap_or(user_query);

    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    let mut recall_succeeded = false;
    let recalled = match backend {
        MemoryBackendKind::Mnemopi if config.mnemopi.auto_recall => {
            if let Ok(banks) = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi) {
                let res = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    mnemopi::recall::recall(&banks, &config.mnemopi, ctx.effective_session_id(), user_query, None),
                )
                .await;
                recall_succeeded = matches!(&res, Ok(Ok(_)));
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
            recall_succeeded = matches!(&res, Ok(Ok(_)));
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

    if recall_succeeded
        && let Ok(mut map) = SESSION_STATES.lock()
        && let Some(state) = map.get_mut(&key)
    {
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
    let backend = ctx.effective_backend(crate::config::config());
    let key = session_key_for(ctx, backend);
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
    if ctx.is_subagent() || ctx.ephemeral {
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

mod retention;
pub use retention::{RetentionEntry, on_session_end_or_compaction, on_turn_end, pending_session_flush};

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
    req: MemoryEditRequest<'_>,
) -> Result<MemoryEditOutcome> {
    let backend = ctx.effective_backend(config);
    if backend != MemoryBackendKind::Mnemopi {
        bail!("`memory_edit` is only available for the 'mnemopi' backend (active: '{backend}').");
    }
    let id = req.id;
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi)?;
    let mut outcome = mnemopi::store::edit_memory(&banks, &config.mnemopi, ctx.effective_session_id(), req).await?;

    if outcome.status == "ok" {
        let key = session_key_for(ctx, backend);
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

/// Store a lesson in the active searchable memory backend.
pub async fn tool_learn_lesson(
    ctx: &SessionMemoryContext,
    config: &Config,
    lesson: &str,
    context: Option<&str>,
    scope: Option<&str>,
) -> Result<serde_json::Value> {
    let backend = ctx.effective_backend(config);
    match backend {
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
    match backend {
        MemoryBackendKind::Off => bail!("Memory backend is off for this session."),
        MemoryBackendKind::Local => {
            let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
            local::read_memory_url(&identity, target)
        }
        MemoryBackendKind::Mnemopi => {
            let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
            let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config.mnemopi)?;
            mnemopi::store::read_memory_url(&banks, target)
        }
        MemoryBackendKind::Hindsight => {
            bail!(
                "HINDSIGHT_UNADDRESSABLE: Hindsight memories cannot be read via `memory://<id>` URLs. Use the `recall` or `reflect` tool instead."
            )
        }
        MemoryBackendKind::Sharpshooter => {
            let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
            sharpshooter::read_memory_url(&identity, target)
        }
        MemoryBackendKind::Wiki => bail!("Wiki memory URLs are handled by the wiki reader."),
    }
}

/// Execute omp `/memory` subcommands (`view`, `stats`, `diagnose`, `queue`, `sync`,
/// `enqueue`, `rebuild`, `clear`, `reset`, `mm ...`).
pub async fn handle_slash_command(
    ctx: &SessionMemoryContext,
    config: &Config,
    args: &[String],
    conversation: &[RetentionEntry],
) -> Result<MemoryCommandReply> {
    let backend = ctx.effective_backend(config);
    let identity = ProjectIdentity::from_working_dir(ctx.working_dir.as_deref());
    let key = session_key_for(ctx, backend);
    let cmd = args
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "view".to_string());

    match cmd.as_str() {
        "view" => {
            let payload = build_developer_instructions(ctx, config);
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
            match backend {
                MemoryBackendKind::Off => Ok(MemoryCommandReply::ok(
                    json!({ "backend": "off" }),
                    "Memory backend is off — there is nothing to sync.",
                )),
                MemoryBackendKind::Sharpshooter => sharpshooter::sync_now(&identity, &config.sharpshooter).await,
                // Every public Local command schedules the next start; only the
                // internal verification path runs the pipeline immediately.
                MemoryBackendKind::Local => {
                    local::sync_now(&identity, &config.memories, Some(&ctx.session_id), false).await
                }
                MemoryBackendKind::Mnemopi => {
                    let retained = retention::sync(ctx, config, conversation).await?;
                    mnemopi::sync_now(&identity, &config.mnemopi, retained).await
                }
                MemoryBackendKind::Hindsight => {
                    let enqueued = retention::sync(ctx, config, conversation).await?;
                    hindsight::sync_now(&identity, &config.hindsight, enqueued).await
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
                MemoryBackendKind::Hindsight => MemoryCommandReply::ok(
                    json!({ "backend": "hindsight", "local_cache_cleared": true, "remote_bank_preserved": true }),
                    "Cleared this session's Hindsight cache. The remote bank and pending writes are preserved.",
                )
                .with_refresh(),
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
            if let Ok(mut map) = SESSION_STATES.lock()
                && let Some(state) = map.get_mut(&key)
            {
                state.first_turn_recall_block = None;
                state.first_turn_recall_done = true;
                state.recalled_ids.clear();
                state.pending_recall_changes.clear();
                state.cached_mental_models.clear();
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

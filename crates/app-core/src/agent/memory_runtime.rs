//! Agent-side wiring for pluggable omp memory backends (`off`, `sharpshooter`,
//! `mnemopi`, `local`, `hindsight`, plus Horon's built-in `wiki` mode).

use super::Agent;
use crate::config::MemoryBackendKind;
use crate::i18n::in_language;
use crate::memory_backends::{self, SessionMemoryContext};
use crate::message::{ContentBlock, Message, Role};
use anyhow::{Result, bail};
use horon_agent_tool_types::Language;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

const PLUGGABLE_MEMORY_TOOLS: [&str; 5] = ["retain", "recall", "reflect", "memory_edit", "learn"];
const WIKI_MEMORY_TOOL: &str = "memory";

/// The caller's own tool policy before the active memory backend adjusts it.
///
/// Every backend switch recomputes only the memory tool names from this
/// snapshot, so returning to `wiki` restores exactly the caller's list, a
/// backend can never widen a restricted list, and a caller's `[tools] disabled`
/// entry always wins over a backend that supports the tool. Tools installed
/// later in the session (a child's `yield`) are outside these names and stay
/// untouched.
#[derive(Debug, Clone, Default)]
pub(super) struct MemoryToolPolicyBaseline {
    allowed: Option<Arc<HashSet<String>>>,
    disabled: Arc<HashSet<String>>,
    /// The untouched default `core` surface. Its backend tools join the open
    /// surface the way `irc` and `checkpoint` do; an explicit allow-list, an
    /// editor/SDK profile, and a narrowed child list are intersected instead
    /// and stay exactly as written.
    join_default_surface: bool,
}

impl MemoryToolPolicyBaseline {
    pub(super) fn new(
        allowed: &Option<Arc<HashSet<String>>>,
        disabled: &Arc<HashSet<String>>,
        join_default_surface: bool,
    ) -> Self {
        Self {
            allowed: allowed.as_ref().map(Arc::clone),
            disabled: Arc::clone(disabled),
            join_default_surface,
        }
    }

    /// Write the active backend's memory surface over the live policy.
    pub(super) fn apply(
        &self,
        backend: MemoryBackendKind,
        autolearn_enabled: bool,
        allowed: &mut Option<Arc<HashSet<String>>>,
        disabled: &mut Arc<HashSet<String>>,
        load_tiers: &mut Arc<crate::config::ToolLoadTiers>,
    ) {
        let supported = backend.agent_tools(autolearn_enabled);
        let mut allowed_changed = false;
        let mut disabled_changed = false;
        let mut tiers_changed = false;
        self.apply_name(
            WIKI_MEMORY_TOOL,
            backend == MemoryBackendKind::Wiki,
            false,
            allowed,
            disabled,
            &mut allowed_changed,
            &mut disabled_changed,
        );
        for name in PLUGGABLE_MEMORY_TOOLS {
            self.apply_name(
                name,
                supported.contains(&name),
                true,
                allowed,
                disabled,
                &mut allowed_changed,
                &mut disabled_changed,
            );
        }
        for &name in supported {
            if tool_is_callable(name, allowed.as_deref(), disabled)
                && load_tiers.explicit_tier(name) != Some(crate::config::LoadMode::Essential)
            {
                Arc::make_mut(load_tiers).force_essential(name);
                tiers_changed = true;
            }
        }
        if allowed_changed && let Some(set) = allowed.take() {
            *allowed = Some(super::shared_tools::share_string_set(Arc::unwrap_or_clone(set)));
        }
        if disabled_changed {
            let owned = Arc::unwrap_or_clone(std::mem::take(disabled));
            *disabled = super::shared_tools::share_string_set(owned);
        }
        if tiers_changed {
            let owned = Arc::unwrap_or_clone(Arc::clone(load_tiers));
            *load_tiers = super::shared_tools::share_load_tiers(owned);
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "tracks change flags so unchanged Arc snapshots stay shared without cloning"
    )]
    fn apply_name(
        &self,
        name: &str,
        supported: bool,
        joins_default_surface: bool,
        allowed: &mut Option<Arc<HashSet<String>>>,
        disabled: &mut Arc<HashSet<String>>,
        allowed_changed: &mut bool,
        disabled_changed: &mut bool,
    ) {
        let caller_denies = self.disabled.contains(name);
        let caller_allows = self.allowed.as_ref().is_none_or(|set| set.contains(name));
        let permitted =
            supported && !caller_denies && (caller_allows || (joins_default_surface && self.join_default_surface));
        if permitted {
            if let Some(set) = allowed.as_mut()
                && !set.contains(name)
            {
                Arc::make_mut(set).insert(name.to_string());
                *allowed_changed = true;
            }
            if disabled.contains(name) {
                Arc::make_mut(disabled).remove(name);
                *disabled_changed = true;
            }
        } else {
            if let Some(set) = allowed.as_mut()
                && set.contains(name)
            {
                Arc::make_mut(set).remove(name);
                *allowed_changed = true;
            }
            if !disabled.contains(name) {
                Arc::make_mut(disabled).insert(name.to_string());
                *disabled_changed = true;
            }
        }
    }
}

/// Fail when turning this session's memory on or off would undo `managed`.
fn keep_managed_memory_with(managed: &crate::config::Managed<'_>, on: bool) -> Result<()> {
    managed.keep("features.memory", on != managed.config.features.memory)?;
    managed.keep(
        "memory.backend",
        on != (managed.config.memory.backend != Some(MemoryBackendKind::Off)),
    )
}

/// Fail when choosing `kind` for this session would undo `managed`.
pub(super) fn keep_managed_backend_with(managed: &crate::config::Managed<'_>, kind: MemoryBackendKind) -> Result<()> {
    keep_managed_memory_with(managed, kind != MemoryBackendKind::Off)?;
    managed.keep("memory.backend", managed.config.memory.backend != Some(kind))
}

/// Fail when turning this session's memory on or off would undo the administrator's setting.
fn keep_managed_memory(on: bool) -> Result<()> {
    let managed = crate::config::Managed::current();
    keep_managed_memory_with(&managed, on)
}

/// Drop a stored choice that `managed` refuses by now.
pub(super) fn keep_allowed_choice_with(session: &mut crate::session::Session, managed: &crate::config::Managed<'_>) {
    session.memory_off = session.memory_off && keep_managed_memory_with(managed, false).is_ok();
    if let Some(kind) = session.memory_backend {
        session.memory_backend = keep_managed_backend_with(managed, kind).is_ok().then_some(kind);
    }
}

/// Drop a stored choice that the administrator's setting refuses by now.
pub(super) fn keep_allowed_choice(session: &mut crate::session::Session) {
    if !session.memory_off && session.memory_backend.is_none() {
        return;
    }
    let managed = crate::config::Managed::current();
    keep_allowed_choice_with(session, &managed);
}

/// Effective `memory_enabled` flag for `session` after [`keep_allowed_choice`].
///
/// A persisted non-`off` backend choice enables memory for that session even
/// when `[features] memory = false`, while `memory_off` always disables it.
pub(super) fn resolved_memory_enabled(session: &crate::session::Session, config: &crate::config::Config) -> bool {
    !session.memory_off
        && (config.features.memory
            || session
                .memory_backend
                .is_some_and(|kind| kind != MemoryBackendKind::Off))
}

fn tool_is_callable(name: &str, allowed: Option<&HashSet<String>>, disabled: &HashSet<String>) -> bool {
    !disabled.contains(name) && allowed.is_none_or(|set| set.contains(name))
}

impl Agent {
    /// Build this session's current [`SessionMemoryContext`].
    pub fn session_memory_context(&self) -> SessionMemoryContext {
        let is_protocol_mode = self.is_protocol_mode
            || match std::env::var("HORON_AGENT_PROTOCOL_MODE") {
                Ok(v) => matches!(v.trim().to_ascii_lowercase().as_str(), "acp" | "rpc"),
                Err(_) => false,
            };
        SessionMemoryContext {
            session_id: self.session.id.clone(),
            parent_session_id: self.session.parent_id.clone(),
            working_dir: self.session.working_dir.clone(),
            is_protocol_mode,
            memory_enabled: self.memory_enabled(),
            backend_override: self.session.memory_backend,
            // A one-shot `run` is an ordinary persisted session: it recalls,
            // retains, and flushes at close like any other. A debug session and
            // a `--no-session` (memory-only) run keep no transcript at all, so
            // they stay excluded.
            ephemeral: self.session.is_debug || self.session.is_memory_only(),
        }
    }

    /// Active memory backend resolved for this session.
    pub fn effective_memory_backend(&self) -> MemoryBackendKind {
        let config = crate::config::config();
        self.session_memory_context().effective_backend(config)
    }

    /// Mark whether this session is driven by ACP or RPC protocol mode.
    pub fn set_protocol_mode(&mut self, is_protocol_mode: bool) {
        self.is_protocol_mode = is_protocol_mode;
        self.sync_memory_context_registration();
    }

    /// Override the memory backend for this session at runtime.
    pub async fn set_memory_backend_override(&mut self, backend: Option<MemoryBackendKind>) {
        let previous = self.effective_memory_backend();
        let position = self.session.active_history_offset() + self.session.active_context().len();
        self.session.memory_backend = backend;
        self.reset_memory_if_backend_changed(previous, position);
        self.sync_memory_context_registration();
        self.sync_memory_backend_tools().await;
    }

    /// Apply the protocol memory policy an attaching ACP or RPC client states.
    ///
    /// The daemon's own process may have been started interactively, so its
    /// environment does not carry the protocol default. Taking the mode from the
    /// subscription makes this session resolve memory as the connecting client
    /// asked, and recomputes the tool surface when the policy actually changes.
    pub async fn apply_protocol_memory_mode(&mut self, is_protocol_mode: bool) {
        if self.is_protocol_mode == is_protocol_mode {
            return;
        }
        let previous = self.effective_memory_backend();
        let position = self.session.active_history_offset() + self.session.active_context().len();
        self.set_protocol_mode(is_protocol_mode);
        self.reset_memory_if_backend_changed(previous, position);
        self.sync_memory_backend_tools().await;
    }

    /// Adopt a client-reported working directory and move this session's memory
    /// surface to the project that directory names.
    ///
    /// A resubscribe can point one session at another project. Turns not yet
    /// written are flushed to the old project first, then its sharpshooter
    /// session and per-session state end. The new project's retention cursor
    /// starts at the end of the current transcript and its tool policy and
    /// registry follow the new directory's trusted `.horon/memory.toml`, so the
    /// earlier conversation stays in the old project.
    pub async fn apply_working_dir_change(&mut self, dir: &str) {
        if self.session.working_dir.as_deref() == Some(dir) {
            return;
        }
        let config = crate::config::config();
        let position = self.session.active_history_offset() + self.session.active_context().len();
        // The still-registered context names the old project, so this flush and
        // the release below settle the old project before the switch.
        self.flush_memory_before_close().await;
        memory_backends::unregister_session_context(&self.session.id);
        self.set_working_dir(dir);
        self.refresh_static_prompt_sources();
        let ctx = self.session_memory_context();
        // The move starts the new project's epoch here; turns after it belong to
        // the new directory and the old project keeps the earlier history.
        let memory_on = ctx.effective_backend(config) != MemoryBackendKind::Off;
        self.session.record_memory_epoch(position, memory_on, Some(dir));
        // The new project's first extraction must not cite the old project.
        self.suppress_previous_memory_context = true;
        memory_backends::reset_session_memory(&ctx, config, position);
        crate::memory::clear_pending_memory(&self.session.id);
        self.sync_memory_context_registration();
        self.sync_memory_backend_tools().await;
    }

    /// Switch this session's backend and enable flag as one transition, so the
    /// previous backend's state is dropped exactly once when it changes.
    ///
    /// Selecting `off` stops memory without forgetting the last backend: an
    /// explicit enable restores it instead of staying off.
    async fn apply_memory_backend_selection(
        &mut self,
        kind: MemoryBackendKind,
        clear_session_override: bool,
    ) -> Result<()> {
        let previous = self.effective_memory_backend();
        let position = self.session.active_history_offset() + self.session.active_context().len();
        self.memory_enabled = kind != MemoryBackendKind::Off;
        if clear_session_override {
            self.session.memory_off = false;
            self.session.memory_backend = None;
        } else {
            self.session.memory_off = kind == MemoryBackendKind::Off;
            if kind != MemoryBackendKind::Off {
                self.session.memory_backend = Some(kind);
            }
        }
        if kind == MemoryBackendKind::Off {
            crate::memory::clear_pending_memory(&self.session.id);
        }
        let memory_on = self.effective_memory_backend() != MemoryBackendKind::Off;
        self.session.record_memory_epoch(position, memory_on, None);
        self.reset_memory_if_backend_changed(previous, position);
        self.sync_memory_context_registration();
        self.sync_memory_backend_tools().await;
        self.save_session()
    }

    /// Turn this session's memory on, restoring a backend that is actually on.
    ///
    /// An explicit enable is the user's choice, so it must not leave the session
    /// at `enabled = true` while the resolved backend stays `off`. A fresh home,
    /// an explicit `[memory] backend = "off"`, a protocol opt-in rule, and a
    /// disabled feature switch all resolve to `off`; the last selected backend
    /// is restored first, then the configured backend and the Local opt-in, and
    /// with no selection or setting the session uses `wiki`. The fallback is
    /// pinned as this session's override so the next resolution cannot slip back
    /// to `off`.
    pub async fn enable_memory(&mut self) -> Result<MemoryBackendKind> {
        let backend = self.select_enabled_memory().await;
        self.save_session()?;
        Ok(backend)
    }

    async fn select_enabled_memory(&mut self) -> MemoryBackendKind {
        let previous = self.effective_memory_backend();
        self.memory_enabled = true;
        self.session.memory_off = false;
        let resolved = self.effective_memory_backend();
        let config = crate::config::config();
        let position = self.session.active_history_offset() + self.session.active_context().len();
        // Enabling ends any open off span at this boundary; turns after it are
        // part of the selected store.
        self.session.record_memory_epoch(position, true, None);
        if previous == MemoryBackendKind::Off && resolved != MemoryBackendKind::Off {
            // Turns while memory was off are not part of the selected store.
            self.suppress_previous_memory_context = true;
            memory_backends::reset_session_memory(&self.session_memory_context(), config, position);
        }
        if resolved != MemoryBackendKind::Off {
            if !config.features.memory || self.is_protocol_mode {
                self.session.memory_backend = Some(resolved);
            }
            self.sync_memory_context_registration();
            self.sync_memory_backend_tools().await;
            return resolved;
        }
        let fallback = self
            .session
            .memory_backend
            .filter(|kind| *kind != MemoryBackendKind::Off)
            .or_else(|| config.memory.backend.filter(|kind| *kind != MemoryBackendKind::Off))
            .or_else(|| (config.memories.enabled == Some(true)).then_some(MemoryBackendKind::Local))
            .unwrap_or(MemoryBackendKind::Wiki);
        self.session.memory_backend = Some(fallback);
        self.reset_memory_if_backend_changed(resolved, position);
        self.sync_memory_context_registration();
        self.sync_memory_backend_tools().await;
        fallback
    }

    /// Record the memory switch state and the project epoch at the boundary
    /// between a stored transcript and the turns this process runs.
    ///
    /// Called on a restore and on a headless recovery. A session saved before
    /// epochs existed keeps its empty `working_dir_epochs` so Local's raw-metadata
    /// fallback still sees the whole session; its memory switch state is still
    /// recorded. A subagent is not summarized by Local and shares its root's
    /// cursor, so it records nothing.
    pub(crate) fn record_memory_resume_boundary(&mut self) {
        let ctx = self.session_memory_context();
        if ctx.is_subagent() {
            return;
        }
        let position = self.session.history_end_position();
        let memory_on = ctx.effective_backend(crate::config::config()) != MemoryBackendKind::Off;
        self.session.record_memory_epoch(position, memory_on, None);
        if !self.session.working_dir_epochs().is_empty() {
            let dir = self.session.working_dir.clone();
            if let Some(dir) = dir.as_deref() {
                self.session.record_working_dir_epoch(position, dir);
            }
        }
    }

    /// Mark the end of the stored transcript as a memory restart boundary.
    ///
    /// A runtime that rebuilds an Agent around an already-stored session (a
    /// headless recovery) starts with no resident cursor. Without this, the
    /// first auto-retain would import the stored history again and the first
    /// extraction would cite turns from before the restart. A subagent shares
    /// its root parent's cursor and must not move it.
    pub(crate) fn mark_memory_restart_boundary(&mut self) {
        self.record_memory_resume_boundary();
        let config = crate::config::config();
        let ctx = self.session_memory_context();
        if ctx.is_subagent() || !ctx.effective_backend(config).is_pluggable() {
            return;
        }
        let position = self.session.active_history_offset() + self.session.active_context().len();
        self.suppress_previous_memory_context = true;
        memory_backends::reset_session_memory(&ctx, config, position);
    }

    /// Drop the previous backend's per-session state when a switch moves the
    /// session to a different backend, so the next turn starts a fresh recall
    /// and only turns after the switch are retained.
    pub(super) fn reset_memory_if_backend_changed(&mut self, previous: MemoryBackendKind, position: usize) {
        let config = crate::config::config();
        let ctx = self.session_memory_context();
        if ctx.effective_backend(config) == previous {
            return;
        }
        // The first extraction after the change must not reference turns from
        // the previous backend, store, or project.
        self.suppress_previous_memory_context = true;
        memory_backends::reset_session_memory(&ctx, config, position);
    }

    /// Flush unretained turns to the active backend and release this session's
    /// registered memory context at a real close (not a reconnect grace).
    ///
    /// The flush future is built (and therefore captures the current cursor)
    /// before the context is unregistered, so the background write still
    /// acknowledges this close instead of starting from an empty cursor.
    pub(crate) fn finish_memory_session(&self) {
        let config = crate::config::config();
        let ctx = self.session_memory_context();
        if ctx.effective_backend(config).is_pluggable() {
            self.spawn_memory_compaction_flush();
        }
        memory_backends::unregister_session_context(&ctx.session_id);
    }

    /// Register this session's memory context so tool invocations and `read memory://`
    /// observe the session's active backend, subagent parentage, and protocol mode.
    pub fn sync_memory_context_registration(&self) {
        let ctx = self.session_memory_context();
        let config = crate::config::config();
        memory_backends::register_session_context(ctx.clone());
        memory_backends::start_session(&ctx, config);
    }

    /// Synchronize the registry, the session allow-list, and the registered
    /// dispatch policy with the active memory backend.
    ///
    /// The memory names are recomputed from the caller's own policy, so the
    /// default `core` surface gains the backend's tools while a restricted
    /// list, an editor/SDK profile, and a child's narrowed list keep only the
    /// intersection, and switching back to `wiki` restores `memory`.
    pub async fn sync_memory_backend_tools(&mut self) {
        let backend = self.recompute_memory_tool_policy();
        let autolearn = crate::config::config().autolearn.enabled;
        self.registry.sync_memory_backend_tools(backend, autolearn).await;
    }

    /// Recompute the memory tool policy and register it for dispatch.
    ///
    /// Resolves the backend through the session context, so the working
    /// directory's trusted `.horon/memory.toml` is honored. Split from the
    /// registry sync for callers that cannot await (a session restore) and
    /// still need the advertised surface and the dispatch policy to agree.
    ///
    /// The returned registration owns the policy entry: binding it replaces
    /// this Agent's earlier entry, and dropping it on the spot would delete the
    /// policy the dispatcher reads for this session.
    pub(crate) fn recompute_memory_tool_policy(&mut self) -> MemoryBackendKind {
        let config = crate::config::config();
        let backend = self.effective_memory_backend();
        self.memory_tool_policy.apply(
            backend,
            config.autolearn.enabled,
            &mut self.allowed_tools,
            &mut self.disabled_tools,
            &mut self.load_tiers,
        );
        self._tool_policy_registration =
            super::consult::register(&self.session, &self.allowed_tools, &self.disabled_tools);
        super::consult::register_runtime_options(&self.session, &self.load_tiers);
        crate::tool::bind_task_parent(
            &self.session,
            &self.provider,
            self.persistent_runtime,
            &self.soft_interrupt_queue,
        );
        crate::tool::bind_session_compaction(&self.session.id, &self.registry.compaction());
        self.locked_tools = None;
        backend
    }

    /// Prepare this turn's memory guidance payload.
    ///
    /// - `Wiki`: delegates verbatim to the existing `build_memory_prompt_nonblocking_shared`.
    /// - `Off`: returns `None`.
    /// - Pluggable omp backends (`Sharpshooter`, `Local`, `Mnemopi`, `Hindsight`): starts
    ///   backend lifecycle, runs first-turn auto-recall / user-prompt delta extraction,
    ///   emits any mid-session `<memory-recall-changes>` reminder, and returns the
    ///   backend's developer instructions payload.
    pub(super) async fn prepare_turn_memory_prompt(
        &mut self,
        messages: &Arc<[Message]>,
    ) -> Option<crate::memory::PendingMemory> {
        let config = crate::config::config();
        let ctx = self.session_memory_context();
        let backend = ctx.effective_backend(config);
        match backend {
            MemoryBackendKind::Wiki => self.build_memory_prompt_nonblocking_shared(Arc::clone(messages)),
            MemoryBackendKind::Off => None,
            MemoryBackendKind::Sharpshooter
            | MemoryBackendKind::Local
            | MemoryBackendKind::Mnemopi
            | MemoryBackendKind::Hindsight => {
                memory_backends::register_session_context(ctx.clone());
                memory_backends::start_session(&ctx, config);
                let fresh_user_turn = crate::message::ends_with_fresh_user_turn(messages);
                let mut recalled_ids = Vec::new();
                let mut recalled_count = 1usize;
                if fresh_user_turn {
                    let (current_user, mut prev_user, mut prev_assistant) = extract_recent_turn_texts(messages);
                    if current_user.is_some() && std::mem::take(&mut self.suppress_previous_memory_context) {
                        prev_user = None;
                        prev_assistant = None;
                    }
                    if let Some(prompt) = current_user.as_deref() {
                        memory_backends::on_user_prompt(
                            &ctx,
                            config,
                            prompt,
                            prev_user.as_deref(),
                            prev_assistant.as_deref(),
                        );
                        let (recalled, reminder) =
                            memory_backends::prepare_turn_memory_with_context(&ctx, config, prompt, |turns| {
                                recent_recall_query(messages, turns)
                            })
                            .await;
                        if let Some((_, count, ids)) = recalled {
                            recalled_count = count.max(1);
                            recalled_ids = ids;
                        }
                        if let Some(rem) = reminder {
                            self.append_memory_change_reminder(&rem);
                        }
                    }
                }
                let payload = memory_backends::build_developer_instructions(&ctx, config)?;
                Some(crate::memory::PendingMemory {
                    prompt: payload,
                    display_prompt: None,
                    computed_at: std::time::Instant::now(),
                    count: recalled_count,
                    memory_ids: recalled_ids,
                })
            }
        }
    }

    fn append_memory_change_reminder(&mut self, reminder: &str) {
        match self.current_turn_system_reminder.as_mut() {
            Some(existing) if !existing.trim().is_empty() => {
                existing.push_str("\n\n");
                existing.push_str(reminder);
            }
            _ => {
                self.current_turn_system_reminder = Some(reminder.to_string());
            }
        }
    }

    /// Notify active pluggable backend when an assistant turn finishes.
    pub(super) async fn notify_memory_turn_end(&self) {
        let config = crate::config::config();
        let ctx = self.session_memory_context();
        if !ctx.effective_backend(config).is_pluggable() {
            return;
        }
        let pairs = self.collect_plain_transcript_pairs();
        memory_backends::on_turn_end(&ctx, config, &pairs).await;
    }

    /// Notify active pluggable backend before compaction or when the session closes.
    pub(super) async fn notify_memory_compaction_or_end(&self) {
        let config = crate::config::config();
        let ctx = self.session_memory_context();
        if !ctx.effective_backend(config).is_pluggable() {
            return;
        }
        let pairs = self.collect_plain_transcript_pairs();
        memory_backends::on_session_end_or_compaction(&ctx, config, &pairs).await;
    }

    /// Await the pending flush for the active pluggable backend.
    ///
    /// A real close uses this so the last turns are durable before the session
    /// entry and its registration disappear; a compaction keeps using the
    /// background form. `horon-agent run` awaits it before its own close, since
    /// a process that exits after the turn would otherwise drop the flush.
    pub async fn flush_memory_before_close(&self) {
        let config = crate::config::config();
        let ctx = self.session_memory_context();
        if !ctx.effective_backend(config).is_pluggable() {
            return;
        }
        let pairs = self.collect_plain_transcript_pairs();
        if pairs.is_empty() {
            return;
        }
        memory_backends::pending_session_flush(ctx, config, pairs).await;
    }

    /// Snapshot the current transcript and flush it to the active pluggable backend in the
    /// background before compaction drops earlier messages from the active window.
    ///
    /// The flush future is built before the task is spawned, so it captures this
    /// turn's cursor synchronously: a task that starts late after the session was
    /// unregistered still writes the snapshot it took, never a fresh empty cursor.
    pub(super) fn spawn_memory_compaction_flush(&self) {
        let config = crate::config::config();
        let ctx = self.session_memory_context();
        if !ctx.effective_backend(config).is_pluggable() {
            return;
        }
        let pairs = self.collect_plain_transcript_pairs();
        if pairs.is_empty() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let flush = memory_backends::pending_session_flush(ctx, config, pairs);
            handle.spawn(flush);
        }
    }

    pub(super) fn collect_plain_transcript_pairs(&self) -> Vec<memory_backends::RetentionEntry> {
        let mut out = Vec::new();
        for (index, msg) in self.session.active_context().iter().enumerate() {
            let role = match msg.role {
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            let mut text = String::new();
            for block in &msg.content {
                if let ContentBlock::Text { text: t, .. } = block {
                    if t.trim_start().starts_with("<system-reminder>") {
                        continue;
                    }
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(t);
                }
            }
            if !text.trim().is_empty() {
                out.push(memory_backends::RetentionEntry {
                    position: self.session.active_history_offset() + index,
                    role,
                    text,
                });
            }
        }
        out
    }

    /// Unified `/memory` command handler used by both `RuntimeCommand::Memory` (daemon/TUI/SDK)
    /// and direct REPL `/memory`.
    pub async fn handle_memory_command(&mut self, args: &[String]) -> Result<(Value, String)> {
        let first = args.first().map(|s| s.trim().to_ascii_lowercase());
        let lang = crate::i18n::effective_language_for_session(self.session_id());
        match first.as_deref() {
            // Built-in Horon toggle & status subcommands
            Some("status") | Some("show") => {
                let backend = self.effective_memory_backend();
                let data = json!({
                    "enabled": self.memory_enabled(),
                    "backend": backend.as_str(),
                    "activity": self.debug_memory_profile(),
                    "pipeline_active": crate::memory_agent::is_active(),
                });
                return Ok((data, status_text(lang, backend, self.memory_enabled())));
            }
            Some("on") | Some("enable") => {
                keep_managed_memory(true)?;
                let backend = self.enable_memory().await?;
                return Ok((
                    json!({
                        "enabled": true,
                        "backend": backend.as_str(),
                        "activity": self.debug_memory_profile(),
                        "pipeline_active": crate::memory_agent::is_active(),
                    }),
                    switched_text(lang, Some(backend)),
                ));
            }
            Some("off") | Some("disable") => {
                keep_managed_memory(false)?;
                self.turn_memory_off()?;
                self.sync_memory_backend_tools().await;
                return Ok((
                    json!({
                        "enabled": false,
                        "backend": "off",
                        "activity": self.debug_memory_profile(),
                        "pipeline_active": crate::memory_agent::is_active(),
                    }),
                    switched_text(lang, None),
                ));
            }
            Some("toggle") => {
                let next = !self.memory_enabled();
                keep_managed_memory(next)?;
                let backend = if next {
                    self.enable_memory().await?
                } else {
                    self.turn_memory_off()?;
                    self.sync_memory_backend_tools().await;
                    MemoryBackendKind::Off
                };
                return Ok((
                    json!({
                        "enabled": next,
                        "backend": backend.as_str(),
                        "activity": self.debug_memory_profile(),
                        "pipeline_active": crate::memory_agent::is_active(),
                    }),
                    switched_text(lang, next.then_some(backend)),
                ));
            }
            Some("extract") => {
                let backend = self.effective_memory_backend();
                if backend != MemoryBackendKind::Wiki {
                    let active = backend.as_str();
                    bail!(in_language!(
                        lang,
                        "`/memory extract` is only available for the wiki backend (active: '{active}'); no wiki sidecar receives this conversation.",
                        "`/memory extract`는 wiki 백엔드에서만 사용할 수 있습니다 (현재: '{active}'). 이 대화를 받는 wiki 사이드카가 없습니다.",
                        "`/memory extract` は wiki バックエンドでのみ使用できます（現在: '{active}'）。この会話を受け取る wiki サイドカーはありません。",
                        "`/memory extract` 仅适用于 wiki 后端（当前：'{active}'）；没有接收此对话的 wiki 边车。",
                        "`/memory extract` solo está disponible para el backend wiki (activo: '{active}'); ningún sidecar wiki recibe esta conversación.",
                    ));
                }
                if !self.memory_enabled() {
                    bail!(in_language!(
                        lang,
                        "Memory is disabled for this session",
                        "이 세션에서는 메모리가 꺼져 있습니다.",
                        "このセッションではメモリが無効です。",
                        "此会话已关闭记忆。",
                        "La memoria está desactivada en esta sesión.",
                    ));
                }
                let transcript = self.build_transcript_for_extraction();
                if transcript.len() < 200 {
                    bail!(in_language!(
                        lang,
                        "Not enough transcript for memory extraction",
                        "메모리를 추출하기에는 대화 내용이 아직 부족합니다.",
                        "メモリを抽出するには会話内容がまだ不足しています。",
                        "对话内容不足，无法提取记忆。",
                        "No hay suficiente conversación para extraer memoria.",
                    ));
                }
                crate::memory_agent::trigger_final_extraction_with_dir(
                    transcript,
                    self.session_id().into(),
                    self.working_dir().map(str::to_string),
                );
                return Ok((
                    json!({ "scheduled": true }),
                    in_language!(
                        lang,
                        "Memory extraction scheduled, not yet completed.",
                        "메모리 추출을 예약했습니다. 아직 끝나지 않았습니다.",
                        "メモリの抽出を予約しました。まだ完了していません。",
                        "已安排记忆提取，尚未完成。",
                        "Extracción de memoria programada; aún no ha terminado.",
                    ),
                ));
            }
            Some("config") => {
                let [_, action, key, value] = args else {
                    bail!(in_language!(
                        lang,
                        "Usage: /memory config set <key> <value>",
                        "사용법: /memory config set <키> <값>",
                        "使い方: /memory config set <キー> <値>",
                        "用法：/memory config set <键> <值>",
                        "Uso: /memory config set <clave> <valor>",
                    ));
                };
                if action != "set" {
                    bail!(in_language!(
                        lang,
                        "Usage: /memory config set <key> <value>",
                        "사용법: /memory config set <키> <값>",
                        "使い方: /memory config set <キー> <値>",
                        "用法：/memory config set <键> <值>",
                        "Uso: /memory config set <clave> <valor>",
                    ));
                }
                let was_autolearn = crate::config::config().autolearn.enabled;
                crate::memory_settings::save(key, value)?;
                let row = crate::effective_settings::effective_settings()
                    .into_iter()
                    .find(|row| row.key == *key)
                    .ok_or_else(|| {
                        anyhow::anyhow!(in_language!(
                            lang,
                            "Saved {key}, but could not read the effective value",
                            "{key}을(를) 저장했지만 적용된 값을 읽지 못했습니다.",
                            "{key} を保存しましたが、有効な値を読み取れませんでした。",
                            "已保存 {key}，但无法读取生效值。",
                            "Se guardó {key}, pero no se pudo leer el valor efectivo.",
                        ))
                    })?;
                if key == "autolearn.enabled" && was_autolearn != crate::config::config().autolearn.enabled {
                    self.sync_memory_backend_tools().await;
                }
                let source = match row.source {
                    crate::effective_settings::EffectiveSource::Default => "default",
                    crate::effective_settings::EffectiveSource::File => "file",
                    crate::effective_settings::EffectiveSource::Env => "env",
                    crate::effective_settings::EffectiveSource::Cli => "cli",
                };
                let effective = &row.value;
                return Ok((
                    json!({"key": key, "saved": value, "effective": row.value, "source": source, "origin": row.origin}),
                    in_language!(
                        lang,
                        "Saved {key} = {value} to config.toml. Effective value: {effective} ({source}). In-flight work is not restarted.",
                        "{key} = {value} 설정을 config.toml에 저장했습니다. 적용 값: {effective} ({source}). 진행 중인 작업은 재시작하지 않습니다.",
                        "{key} = {value} を config.toml に保存しました。有効な値: {effective} ({source})。実行中の処理は再起動しません。",
                        "已将 {key} = {value} 保存到 config.toml。生效值：{effective}（{source}）。进行中的任务不会重启。",
                        "Se guardó {key} = {value} en config.toml. Valor efectivo: {effective} ({source}). El trabajo en curso no se reinicia.",
                    ),
                ));
            }
            Some("backend") => {
                let rest = &args[1..];
                if rest.is_empty() {
                    let backend = self.effective_memory_backend();
                    return Ok((
                        json!({
                            "backend": backend.as_str(),
                            "available": ["off", "sharpshooter", "mnemopi", "local", "hindsight", "wiki"],
                        }),
                        {
                            let backend = backend.as_str();
                            in_language!(
                                lang,
                                "Active memory backend: {backend}",
                                "사용 중인 메모리 백엔드: {backend}",
                                "使用中のメモリバックエンド: {backend}",
                                "当前记忆后端：{backend}",
                                "Backend de memoria activo: {backend}",
                            )
                        },
                    ));
                }
                let (persist, target_raw) =
                    if rest[0].eq_ignore_ascii_case("global") || rest[0].eq_ignore_ascii_case("--save") {
                        let Some(val) = rest.get(1) else {
                            bail!(in_language!(
                                lang,
                                "Usage: /memory backend [global] <off|sharpshooter|mnemopi|local|hindsight|wiki>",
                                "사용법: /memory backend [global] <off|sharpshooter|mnemopi|local|hindsight|wiki>",
                                "使い方: /memory backend [global] <off|sharpshooter|mnemopi|local|hindsight|wiki>",
                                "用法：/memory backend [global] <off|sharpshooter|mnemopi|local|hindsight|wiki>",
                                "Uso: /memory backend [global] <off|sharpshooter|mnemopi|local|hindsight|wiki>",
                            ));
                        };
                        (true, val.as_str())
                    } else {
                        (false, rest[0].as_str())
                    };
                let kind = MemoryBackendKind::parse(target_raw).ok_or_else(|| {
                    anyhow::anyhow!(in_language!(
                        lang,
                        "Unknown memory backend '{target_raw}'. Expected: off, sharpshooter, mnemopi, local, hindsight, wiki",
                        "알 수 없는 메모리 백엔드 '{target_raw}'입니다. 사용 가능: off, sharpshooter, mnemopi, local, hindsight, wiki",
                        "不明なメモリバックエンド '{target_raw}' です。指定可能: off, sharpshooter, mnemopi, local, hindsight, wiki",
                        "未知的记忆后端“{target_raw}”。可选值：off、sharpshooter、mnemopi、local、hindsight、wiki",
                        "Backend de memoria desconocido '{target_raw}'. Valores esperados: off, sharpshooter, mnemopi, local, hindsight, wiki",
                    ))
                })?;
                {
                    // Not held across the await below: the check is not `Send`.
                    let managed = crate::config::Managed::current();
                    keep_managed_backend_with(&managed, kind)?;
                }
                if persist {
                    crate::config::Config::set_memory_backend(Some(kind))?;
                }
                self.apply_memory_backend_selection(kind, persist).await?;
                return Ok((
                    json!({
                        "backend": kind.as_str(),
                        "persisted": persist,
                    }),
                    backend_chosen_text(lang, kind, persist),
                ));
            }
            _ => {}
        }

        // Standard omp `/memory` commands: `view` (default when empty), `stats`, `diagnose`,
        // `queue`, `sync`, `enqueue`, `rebuild`, `clear`, `reset`, `mm ...`.
        let config = crate::config::config();
        let ctx = self.session_memory_context();
        let backend = ctx.effective_backend(config);
        // For bare `/memory` on Wiki backend, return either injected summary payload or status cleanly.
        if first.is_none() && backend == MemoryBackendKind::Wiki {
            let summary = self.working_dir().and_then(|dir| {
                crate::memory::MemoryManager::new()
                    .with_project_dir(dir)
                    .consolidation_summary()
                    .map(|(text, _)| text)
            });
            let msg = summary.clone().unwrap_or_else(|| {
                in_language!(
                    lang,
                    "Memory payload is empty (memory backend off, disabled, or no memory available).",
                    "아직 저장된 메모리가 없습니다.",
                    "保存されたメモリはまだありません。",
                    "还没有保存的记忆。",
                    "Todavía no hay memoria guardada.",
                )
            });
            return Ok((
                json!({
                    "enabled": self.memory_enabled(),
                    "backend": "wiki",
                    "payload": summary,
                    "activity": self.debug_memory_profile(),
                    "pipeline_active": crate::memory_agent::is_active(),
                }),
                msg,
            ));
        }

        let conversation = if matches!(first.as_deref(), Some("sync" | "enqueue" | "rebuild")) {
            self.collect_plain_transcript_pairs()
        } else {
            Vec::new()
        };
        let reply = memory_backends::handle_slash_command(&ctx, config, args, &conversation).await?;
        if reply.refresh_prompt {
            self.locked_tools = None;
        }
        let message = if matches!(first.as_deref(), None | Some("view")) && reply.data["payload"].is_null() {
            in_language!(
                lang,
                "Memory payload is empty (memory backend off, disabled, or no memory available).",
                "아직 저장된 메모리가 없습니다.",
                "保存されたメモリはまだありません。",
                "还没有保存的记忆。",
                "Todavía no hay memoria guardada.",
            )
        } else if matches!(first.as_deref(), Some("stats" | "diagnose")) && backend == MemoryBackendKind::Off {
            in_language!(
                lang,
                "Memory backend is off — there is nothing to show.",
                "메모리 백엔드가 꺼져 있어 표시할 내용이 없습니다.",
                "メモリバックエンドがオフのため、表示する内容はありません。",
                "记忆后端已关闭，没有可显示的内容。",
                "El backend de memoria está desactivado; no hay nada que mostrar.",
            )
        } else {
            reply.message
        };
        Ok((reply.data, message))
    }
}

fn status_text(lang: Language, backend: MemoryBackendKind, allowed: bool) -> String {
    let on = backend != MemoryBackendKind::Off;
    let backend = backend.as_str();
    let [state, session] = match lang {
        Language::En => [
            if on { "on" } else { "off" },
            if allowed { "allowed" } else { "disabled" },
        ],
        Language::Ko => [if on { "켜짐" } else { "꺼짐" }, if allowed { "사용" } else { "꺼 둠" }],
        Language::Jp => [if on { "オン" } else { "オフ" }, if allowed { "許可" } else { "無効" }],
        Language::Zh => [if on { "开" } else { "关" }, if allowed { "允许" } else { "已关闭" }],
        Language::Es => [
            if on { "activada" } else { "desactivada" },
            if allowed { "permitida" } else { "desactivada" },
        ],
    };
    in_language!(
        lang,
        "Memory: {state} (backend: {backend}, session: {session})",
        "메모리: {state} (백엔드: {backend}, 이 세션: {session})",
        "メモリ: {state} (バックエンド: {backend}、このセッション: {session})",
        "记忆：{state}（后端：{backend}，此会话：{session}）",
        "Memoria: {state} (backend: {backend}, sesión: {session})",
    )
}

/// What a session did with its memory: on with a backend, or off.
fn switched_text(lang: Language, on: Option<MemoryBackendKind>) -> String {
    let Some(backend) = on else {
        return in_language!(
            lang,
            "Memory disabled for this session.",
            "이 세션의 메모리를 껐습니다.",
            "このセッションのメモリを無効にしました。",
            "已关闭此会话的记忆。",
            "Memoria desactivada en esta sesión.",
        );
    };
    let backend = backend.as_str();
    in_language!(
        lang,
        "Memory enabled for this session (backend: {backend}).",
        "이 세션의 메모리를 켰습니다 (백엔드: {backend}).",
        "このセッションのメモリを有効にしました (バックエンド: {backend})。",
        "已开启此会话的记忆（后端：{backend}）。",
        "Memoria activada en esta sesión (backend: {backend}).",
    )
}

fn backend_chosen_text(lang: Language, backend: MemoryBackendKind, saved: bool) -> String {
    let backend = backend.as_str();
    if saved {
        in_language!(
            lang,
            "Switched memory backend to '{backend}' and saved to config.toml.",
            "메모리 백엔드를 '{backend}'(으)로 바꾸고 config.toml에 저장했습니다.",
            "メモリバックエンドを '{backend}' に切り替え、config.toml に保存しました。",
            "已将记忆后端切换为“{backend}”并保存到 config.toml。",
            "Backend de memoria cambiado a '{backend}' y guardado en config.toml.",
        )
    } else {
        in_language!(
            lang,
            "Switched session memory backend to '{backend}'.",
            "이 세션의 메모리 백엔드를 '{backend}'(으)로 바꿨습니다.",
            "このセッションのメモリバックエンドを '{backend}' に切り替えました。",
            "已将此会话的记忆后端切换为“{backend}”。",
            "Backend de memoria de la sesión cambiado a '{backend}'.",
        )
    }
}

fn recent_recall_query(messages: &[Message], turns: usize) -> Option<String> {
    let mut users = 0;
    let mut text = Vec::new();
    // Both backends clip the query from the end. Give the active prompt first.
    for message in messages.iter().rev() {
        let prior_len = text.len();
        for block in &message.content {
            if let ContentBlock::Text { text: body, .. } = block {
                let body = body.trim();
                if !body.is_empty() && !body.starts_with("<system-reminder>") {
                    text.push(body);
                }
            }
        }
        if message.role == Role::User && text.len() > prior_len {
            users += 1;
            if users == turns {
                break;
            }
        }
    }
    if users < 2 {
        return None;
    }
    Some(text.join("\n"))
}

fn extract_recent_turn_texts(messages: &[Message]) -> (Option<String>, Option<String>, Option<String>) {
    let mut users = Vec::new();
    let mut last_assistant = None;
    for msg in messages.iter().rev() {
        let mut text = String::new();
        for block in &msg.content {
            if let ContentBlock::Text { text: t, .. } = block {
                if t.trim_start().starts_with("<system-reminder>") {
                    continue;
                }
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(t);
            }
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        match msg.role {
            Role::User => {
                users.push(trimmed.to_string());
                if users.len() >= 2 && last_assistant.is_some() {
                    break;
                }
            }
            Role::Assistant => {
                if last_assistant.is_none() && !users.is_empty() {
                    last_assistant = Some(trimmed.to_string());
                }
            }
        }
    }
    let current_user = users.first().cloned();
    let prev_user = users.get(1).cloned();
    (current_user, prev_user, last_assistant)
}

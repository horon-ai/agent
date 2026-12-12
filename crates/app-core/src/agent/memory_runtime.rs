//! Agent-side wiring for pluggable omp memory backends (`off`, `sharpshooter`,
//! `mnemopi`, `local`, `hindsight`, plus Horon's built-in `wiki` mode).

use super::Agent;
use crate::config::MemoryBackendKind;
use crate::memory_backends::{self, SessionMemoryContext};
use crate::message::{ContentBlock, Message, Role};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::sync::Arc;

const PLUGGABLE_MEMORY_TOOLS: [&str; 5] = ["retain", "recall", "reflect", "memory_edit", "learn"];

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
            memory_enabled: self.memory_enabled,
            backend_override: self.memory_backend_override,
            ephemeral: self.session.is_debug || self.closes_after_run,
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
        self.memory_backend_override = backend;
        self.sync_memory_context_registration();
        self.sync_memory_backend_tools().await;
    }

    /// Register this session's memory context so tool invocations and `read memory://`
    /// observe the session's active backend, subagent parentage, and protocol mode.
    pub fn sync_memory_context_registration(&self) {
        let ctx = self.session_memory_context();
        let config = crate::config::config();
        memory_backends::register_session_context(ctx.clone());
        memory_backends::start_session(&ctx, config);
    }

    /// Synchronize the registry and session tool allow-list with the active memory backend.
    ///
    /// Leaves the default `Wiki` surface completely untouched so `CORE_TOOLS` and
    /// `CORE_DISCOVERABLE_TOOLS` invariants stay unchanged.
    pub async fn sync_memory_backend_tools(&mut self) {
        let config = crate::config::config();
        let backend = self.effective_memory_backend();
        let autolearn = config.autolearn.enabled;
        self.registry.sync_memory_backend_tools(backend, autolearn).await;
        if backend == MemoryBackendKind::Wiki {
            return;
        }
        let wanted = backend.agent_tools(autolearn);
        if let Some(allowed) = self.allowed_tools.as_mut() {
            allowed.remove("memory");
            for name in PLUGGABLE_MEMORY_TOOLS {
                if wanted.contains(&name) {
                    allowed.insert(name.to_string());
                } else {
                    allowed.remove(name);
                }
            }
        }
        self.disabled_tools.insert("memory".to_string());
        for name in PLUGGABLE_MEMORY_TOOLS {
            if wanted.contains(&name) {
                self.disabled_tools.remove(name);
                self.load_tiers.force_essential(name);
            } else {
                self.disabled_tools.insert(name.to_string());
            }
        }
        self._tool_policy_registration = crate::tool::register_session_tool_policy(
            &self.session.id,
            self.allowed_tools.clone(),
            self.disabled_tools.clone(),
        );
        crate::tool::bind_task_parent(&self.session, &self.provider, self.persistent_runtime);
        crate::tool::register_session_load_tiers(&self.session.id, self.load_tiers.clone());
        self.locked_tools = None;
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
                    let (current_user, prev_user, prev_assistant) = extract_recent_turn_texts(messages);
                    if let Some(prompt) = current_user.as_deref() {
                        memory_backends::on_user_prompt(
                            &ctx,
                            config,
                            prompt,
                            prev_user.as_deref(),
                            prev_assistant.as_deref(),
                        );
                        let (recalled, reminder) = memory_backends::prepare_turn_memory(&ctx, config, prompt).await;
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

    /// Snapshot the current transcript and flush it to the active pluggable backend in the
    /// background before compaction drops earlier messages from the active window.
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
            let config = config.clone();
            handle.spawn(async move {
                memory_backends::on_session_end_or_compaction(&ctx, &config, &pairs).await;
            });
        }
    }

    fn collect_plain_transcript_pairs(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for msg in self.session.active_context() {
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
                out.push((role.to_string(), text));
            }
        }
        out
    }

    /// Unified `/memory` command handler used by both `RuntimeCommand::Memory` (daemon/TUI/SDK)
    /// and direct REPL `/memory`.
    pub async fn handle_memory_command(&mut self, args: &[String]) -> Result<(Value, String)> {
        let first = args.first().map(|s| s.trim().to_ascii_lowercase());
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
                let msg = format!(
                    "Memory: {} (backend: {})",
                    if self.memory_enabled() { "on" } else { "off" },
                    backend.as_str()
                );
                return Ok((data, msg));
            }
            Some("on") | Some("enable") => {
                self.set_memory_enabled(true);
                self.sync_memory_backend_tools().await;
                let backend = self.effective_memory_backend();
                return Ok((
                    json!({
                        "enabled": true,
                        "backend": backend.as_str(),
                        "activity": self.debug_memory_profile(),
                        "pipeline_active": crate::memory_agent::is_active(),
                    }),
                    format!("Memory enabled for this session (backend: {}).", backend.as_str()),
                ));
            }
            Some("off") | Some("disable") => {
                self.set_memory_enabled(false);
                self.sync_memory_backend_tools().await;
                return Ok((
                    json!({
                        "enabled": false,
                        "backend": "off",
                        "activity": self.debug_memory_profile(),
                        "pipeline_active": crate::memory_agent::is_active(),
                    }),
                    "Memory disabled for this session.".to_string(),
                ));
            }
            Some("toggle") => {
                let next = !self.memory_enabled();
                self.set_memory_enabled(next);
                self.sync_memory_backend_tools().await;
                let backend = self.effective_memory_backend();
                return Ok((
                    json!({
                        "enabled": next,
                        "backend": backend.as_str(),
                        "activity": self.debug_memory_profile(),
                        "pipeline_active": crate::memory_agent::is_active(),
                    }),
                    format!(
                        "Memory {} for this session (backend: {}).",
                        if next { "enabled" } else { "disabled" },
                        backend.as_str()
                    ),
                ));
            }
            Some("extract") => {
                if !self.memory_enabled() {
                    bail!("Memory is disabled for this session");
                }
                let transcript = self.build_transcript_for_extraction();
                if transcript.len() < 200 {
                    bail!("Not enough transcript for memory extraction");
                }
                crate::memory_agent::trigger_final_extraction_with_dir(
                    transcript,
                    self.session_id().into(),
                    self.working_dir().map(str::to_string),
                );
                return Ok((
                    json!({ "scheduled": true }),
                    "Memory extraction scheduled, not yet completed.".to_string(),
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
                        format!("Active memory backend: {}", backend.as_str()),
                    ));
                }
                let (persist, target_raw) =
                    if rest[0].eq_ignore_ascii_case("global") || rest[0].eq_ignore_ascii_case("--save") {
                        let Some(val) = rest.get(1) else {
                            bail!("Usage: /memory backend [global] <off|sharpshooter|mnemopi|local|hindsight|wiki>");
                        };
                        (true, val.as_str())
                    } else {
                        (false, rest[0].as_str())
                    };
                let kind = MemoryBackendKind::parse(target_raw).ok_or_else(|| {
                    anyhow::anyhow!(
                        "Unknown memory backend '{target_raw}'. Expected: off, sharpshooter, mnemopi, local, hindsight, wiki"
                    )
                })?;
                if persist {
                    crate::config::Config::set_memory_backend(Some(kind))?;
                }
                self.memory_enabled = kind != MemoryBackendKind::Off;
                self.set_memory_backend_override(Some(kind)).await;
                return Ok((
                    json!({
                        "backend": kind.as_str(),
                        "persisted": persist,
                    }),
                    if persist {
                        format!(
                            "Switched memory backend to '{}' and saved to config.toml.",
                            kind.as_str()
                        )
                    } else {
                        format!("Switched session memory backend to '{}'.", kind.as_str())
                    },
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
                "Memory payload is empty (memory backend off, disabled, or no memory available).".to_string()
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

        let transcript = matches!(first.as_deref(), Some("sync" | "enqueue" | "rebuild"))
            .then(|| self.build_transcript_for_extraction());
        let reply = memory_backends::handle_slash_command(&ctx, config, args, transcript.as_deref()).await?;
        if reply.refresh_prompt {
            self.locked_tools = None;
        }
        Ok((reply.data, reply.message))
    }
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

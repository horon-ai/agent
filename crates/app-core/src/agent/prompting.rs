use super::Agent;
use crate::logging;
use crate::message::{Message, ToolDefinition};
use crate::session::StoredMessage;

#[path = "run_prompt.rs"]
mod run_prompt;
#[path = "swarm_delegation.rs"]
pub(super) mod swarm_delegation;

impl Agent {
    /// Add text after this session's composed system prompt, for this process only.
    /// Nothing is stored in the session; the text is bounded.
    pub fn set_appended_system_text(&mut self, text: &str) -> anyhow::Result<()> {
        run_prompt::set_appended(&self.session.id, text)
    }

    /// Clear any per-run appended system prompt text recorded for `session_id`.
    pub(crate) fn clear_appended_system_text(session_id: &str) {
        run_prompt::clear_appended(session_id);
    }

    pub(crate) fn runtime_skills_snapshot(&self) -> serde_json::Value {
        let registry = self.current_skills_snapshot();
        let mut loaded = registry.list();
        loaded.sort_by(|a, b| a.name.cmp(&b.name));
        let skills: Vec<_> = loaded
            .iter()
            .map(|skill| {
                serde_json::json!({
                    "name": skill.name, "description": skill.description,
                    "path": skill.path, "allowed_tools": skill.allowed_tools,
                })
            })
            .collect();
        let endorsed: Vec<_> = crate::skill::endorsed_skills()
            .iter()
            .map(|skill| {
                serde_json::json!({
                    "name": skill.name, "description": skill.description, "category": skill.category,
                    "source": skill.source, "install": skill.install, "installed": registry.contains(skill.name),
                })
            })
            .collect();
        serde_json::json!({"skills": skills, "endorsed": endorsed, "active_skill": self.active_skill})
    }

    pub(crate) fn runtime_agent_model_overrides(&self) -> serde_json::Value {
        serde_json::json!(self.session.agent_model_overrides)
    }

    pub(crate) async fn runtime_context_snapshot(&self) -> serde_json::Value {
        let mut context = self.debug_context().await;
        let messages = self.session.visible_conversation_messages();
        let context_window = self.provider_context_window();
        let tokens = Self::context_token_estimate(&context, &messages, context_window);
        context["tokens"] = tokens;
        context["messages"] = serde_json::json!(messages);
        context["context_window"] = serde_json::json!(context_window);
        context
    }

    /// Explicitly prepare/freeze the same tool surface used by provider turns.
    /// Unlike `debug_context`, this may update the tool cache. It never calls a provider.
    pub async fn prepare_debug_context(&mut self) -> serde_json::Value {
        let prepared_tools = self.tool_definitions().await;
        let mut context = self.debug_context().await;
        context["prepared_tools"] = serde_json::json!(&prepared_tools[..]);
        context
    }

    /// Inspect the next request's static context without inference, prewarming,
    /// or locking a new tool snapshot. Pending memory is deliberately not consumed.
    pub async fn debug_context(&self) -> serde_json::Value {
        self.ensure_listed_tools_index().await;
        let current_tools = self.tool_definitions_for_debug().await;
        let effective_tools: &[ToolDefinition] = self.locked_tools.as_deref().unwrap_or(&current_tools);
        let prompt = self.build_request_system_prompt(effective_tools);
        let locked_tool_names = self
            .locked_tools
            .as_ref()
            .map(|tools| tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>());
        serde_json::json!({
            "session_id": self.session.id,
            "working_dir": self.session.working_dir,
            "system_prompt": {
                "static": prompt.static_part,
                "dynamic": prompt.dynamic_part,
                "pending_memory_included": false,
            },
            "tools_locked": self.locked_tools.is_some(),
            "locked_tool_names": locked_tool_names,
            "effective_tools": effective_tools,
            "current_tools": current_tools,
        })
    }

    /// Token estimates for the `/context` report.
    ///
    /// The payload the command returns carries the text of the prompt, the tools and
    /// the conversation but no counts, and the terminal client may not link an
    /// estimator (its only workspace dependencies are the SDK and the contract
    /// crate). One measurement therefore lives here, priced by the same
    /// content-aware estimator the prompt prefix log uses: the system prompt by its
    /// text, each tool by its name, description and schema, and each visible message
    /// by its content blocks plus one token of framing.
    ///
    /// These are estimates, not provider-reported usage: only a completed request
    /// reports that, and it covers a request that already carried the conversation.
    fn context_token_estimate(
        context: &serde_json::Value,
        messages: &[&StoredMessage],
        context_window: usize,
    ) -> serde_json::Value {
        let price = crate::util::estimate_tokens;
        let prompt = &context["system_prompt"];
        let static_tokens = prompt["static"].as_str().map_or(0, price);
        let dynamic_tokens = prompt["dynamic"].as_str().map_or(0, price);
        let mut eager = 0;
        let mut deferred = 0;
        let mut count = 0;
        let mut deferred_count = 0;
        for tool in context["effective_tools"].as_array().into_iter().flatten() {
            let tokens = tool["name"].as_str().map_or(0, price)
                + tool["description"].as_str().map_or(0, price)
                + tool.get("input_schema").map_or(0, |schema| price(&schema.to_string()));
            if tool["defer_loading"].as_bool().unwrap_or(false) {
                deferred += tokens;
                deferred_count += 1;
            } else {
                eager += tokens;
            }
            count += 1;
        }
        // One token per message for the framing `message_token_count` charges,
        // without building a `Message` for every stored row.
        let message_tokens: usize = messages
            .iter()
            .map(|message| crate::compaction::content_token_count(&message.content) + 1)
            .sum();
        serde_json::json!({
            "system": {
                "static": static_tokens,
                "dynamic": dynamic_tokens,
                "total": static_tokens + dynamic_tokens,
            },
            "tools": {
                "eager": eager,
                "deferred": deferred,
                "total": eager + deferred,
                "count": count,
                "deferred_count": deferred_count,
            },
            "messages": { "total": message_tokens, "count": messages.len() },
            "context_window": context_window,
        })
    }

    pub(super) fn log_prompt_prefix_accounting(
        &self,
        split: &crate::prompt::SplitSystemPrompt,
        tools: &[ToolDefinition],
    ) {
        let system_tokens = self.system_prompt_token_estimate(split);
        let tool_tokens = ToolDefinition::aggregate_prompt_token_estimate(tools);
        let prefix_tokens = system_tokens + tool_tokens;
        logging::info(&format!(
            "Prompt prefix estimate: total={} tokens (system={} tools={})",
            prefix_tokens, system_tokens, tool_tokens
        ));
    }

    pub(super) fn build_memory_prompt_nonblocking_shared(
        &self,
        messages: std::sync::Arc<[Message]>,
    ) -> Option<crate::memory::PendingMemory> {
        if !self.memory_enabled {
            return None;
        }

        let session_id = &self.session.id;

        let fresh_user_turn = crate::message::ends_with_fresh_user_turn(&messages);

        // Memory reaches a turn two ways, and only one is automatic. The
        // consolidation summary below is the durable, project-scoped half. The
        // other half is the agent's own `memory` tool call: recall is explicit,
        // which is why no background relevance pass is enqueued here. A pass
        // would have to guess the query from the turn and spend a provider call
        // on every user message, and the tool already answers the query the
        // agent actually wrote.
        if fresh_user_turn {
            crate::memory_agent::update_context_sync_with_dir(session_id, messages, self.session.working_dir.clone());
        }

        // The consolidated cross-session summary is the durable half of memory
        // guidance: one bounded digest per project, rewritten by the pass that
        // runs after extraction. It rides in the same injection slot as this
        // turn's relevance payload and adds nothing until a pass has run.
        let summary = if fresh_user_turn {
            self.session.working_dir.as_deref().and_then(|dir| {
                crate::memory::MemoryManager::new()
                    .with_project_dir(dir)
                    .consolidation_summary()
            })
        } else {
            None
        };

        memory_guidance(summary)
    }

    fn append_current_turn_system_reminder(&self, split: &mut crate::prompt::SplitSystemPrompt) {
        // Read through the bounded accessor, so a reminder a writer assigned
        // directly cannot carry more text than the slot's caps allow.
        let Some(reminder) = self.bounded_turn_reminder() else {
            return;
        };

        if !split.dynamic_part.is_empty() {
            split.dynamic_part.push_str("\n\n");
        }
        split.dynamic_part.push_str("# System Reminder\n\n");
        split.dynamic_part.push_str(&reminder);
    }

    /// The transcript's original Session Context is immutable. A resumed
    /// session may have been moved while its agent was offline, so compare
    /// against the live directory here instead of relying on an in-memory flag.
    fn append_working_directory_directive(&self, split: &mut crate::prompt::SplitSystemPrompt) {
        let Some(current) = self.session.working_dir.as_deref() else {
            return;
        };

        const DIRECTIVE: &str = "# Working Directory\nActive working directory:";
        let mut initial = None;
        let mut has_prior_directive = false;
        for message in self.session.active_context() {
            if !matches!(message.display_role, Some(crate::session::StoredDisplayRole::System)) {
                continue;
            }
            for block in &message.content {
                let crate::message::ContentBlock::Text { text, .. } = block else {
                    continue;
                };
                if let Some(context) = text.strip_prefix("<system-reminder>\n# Session Context\n") {
                    initial = initial.or_else(|| {
                        context
                            .lines()
                            .find_map(|line| line.strip_prefix("Working directory: "))
                    });
                }
                if let Some(context) = text.strip_prefix("<system-reminder>\n# Turn context\n") {
                    has_prior_directive |= context.contains(DIRECTIVE);
                }
            }
        }

        // Remind only when there is evidence of an older directory. An
        // archived override can remain after moving back, and a recorded
        // directory epoch can outlive the initial context after compaction.
        // Older transcripts without either remain byte-for-byte unchanged.
        let has_stale_directory = initial.is_some_and(|dir| dir != current)
            || self
                .session
                .working_dir_epochs()
                .iter()
                .any(|epoch| epoch.dir != current);
        if !has_stale_directory && !has_prior_directive {
            return;
        }
        if !split.dynamic_part.is_empty() {
            split.dynamic_part.push_str("\n\n");
        }
        split.dynamic_part.push_str(&format!(
            "{DIRECTIVE} {current:?}\n\
             Use this directory for relative project paths and as the default tool cwd. \
             An earlier session directory and its Git branch are historical; check Git in the active directory."
        ));
    }

    /// Append the day-stable active timezone directive to `dynamic_part` only
    /// when `# Session Context` does not already carry the active IANA zone,
    /// UTC offset, and local date (or when an earlier `# Timezone` directive in
    /// the transcript must be superseded). Unchanged same-day sessions keep
    /// zero turn-context overhead while mid-session switches, inherited
    /// overrides, midnight rollovers, and DST transitions update immediately.
    fn append_timezone_directive(&self, split: &mut crate::prompt::SplitSystemPrompt) {
        let mut has_prior_directive = false;
        let mut session_context: Option<&str> = None;
        for message in self.session.active_context() {
            for block in &message.content {
                if let crate::message::ContentBlock::Text { text, .. } = block {
                    if text.contains("# Timezone\nActive timezone:") {
                        has_prior_directive = true;
                    }
                    if session_context.is_none() && text.starts_with("<system-reminder>\n# Session Context") {
                        session_context = Some(text.as_str());
                    }
                }
            }
        }

        let (setting, effective, _) = crate::timezone::effective_session_timezone_with_source(&self.session.id);
        let now_utc = horon_agent_time::OffsetDateTime::now_utc();
        let should_emit = if has_prior_directive {
            true
        } else if let Some(ctx) = session_context {
            !crate::timezone::session_context_matches_at(ctx, effective, now_utc)
        } else {
            !setting.is_auto() || crate::timezone::session_timezone_override(&self.session.id).is_some()
        };
        if !should_emit {
            return;
        }

        let directive = crate::timezone::prompt_directive_at(setting, effective, now_utc);
        if !split.dynamic_part.is_empty() {
            split.dynamic_part.push_str("\n\n");
        }
        split.dynamic_part.push_str(&directive);
    }

    /// Append this session's working notes to the turn context.
    ///
    /// They live in the dynamic part, never the cached prefix: the model
    /// rewrites them mid-session, and a prefix that changed every time the
    /// notes did would invalidate the provider's cache on every request.
    fn append_context_notes(&self, split: &mut crate::prompt::SplitSystemPrompt) {
        if !crate::config::config().tools.context_notes {
            return;
        }
        let Ok(Some(notes)) = crate::context_notes::load(&self.session.id) else {
            return;
        };
        let notes = notes.trim();
        if notes.is_empty() {
            return;
        }
        if !split.dynamic_part.is_empty() {
            split.dynamic_part.push_str("\n\n");
        }
        split.dynamic_part.push_str("# Context Notes\n\n");
        split.dynamic_part.push_str(
            "Your working notes for this session (update them with the context_notes tool; keep one line per item and replace stale entries):\n\n",
        );
        split.dynamic_part.push_str(notes);
    }

    /// Build the cacheable guidance from the definitions used for this request.
    pub(super) fn build_request_system_prompt(&self, tools: &[ToolDefinition]) -> crate::prompt::SplitSystemPrompt {
        let mut split = self.build_system_prompt_split(None);
        if self.session.system_prompt.is_some() {
            return split;
        }
        let toolbox = tools
            .iter()
            .any(|tool| tool.name == crate::config::TOOLBOX_TOOL && !tool.defer_loading);

        if crate::config::config().tools.eval
            && let Some(eval) = tools.iter().find(|tool| tool.name == "eval")
            && (!eval.defer_loading || toolbox || self.provider.supports_deferred_tools())
        {
            Self::append_static_section(
                &mut split.static_part,
                "# Python cells (`eval`)\n\
                 Use `eval` for Python computation or data processing, especially when later cells reuse intermediate values. \
                 Pass Python source as `code`. Variables persist in the session until reset, timeout, or kernel shutdown. \
                 Set `reset: true` for a fresh kernel. A cell asks for approval exactly like a shell command, and a denied cell does not run. \
                 Inside Python, call allowed Horon tools with top-level `await`, for example \
                 `await tool.read(file_path=\"notes.txt\")`. Print values you want back. \
                 The default timeout is 30 seconds. Each cell can make up to 64 bridge calls, with frames up to 256 KiB.",
            );
            if eval.defer_loading && toolbox {
                split.static_part.push_str(
                    " If `eval` is not in the direct tool list, use `toolbox` with `action: \"run\"`, `tool: \"eval\"`, \
                     and `args` containing the cell's `code` and any `timeout` or `reset` options.",
                );
            }
        }

        if let Some(section) = swarm_delegation::section(self, tools, toolbox) {
            Self::append_static_section(&mut split.static_part, &section);
        }

        split
    }

    /// Build split system prompt for better caching.
    pub(crate) fn build_system_prompt_split(&self, memory_prompt: Option<&str>) -> crate::prompt::SplitSystemPrompt {
        // Read the frozen index once: it is the same rows on every turn, and an
        // SDK system-prompt override carries it too, so those sessions keep the
        // tool names a listed session would have.
        let listed_tools = self.listed_tools_section();
        if let Some(ref override_prompt) = self.session.system_prompt {
            let mut static_part = override_prompt.clone();
            if let Some(section) = listed_tools {
                Self::append_static_section(&mut static_part, &section);
            }
            if let Some(extra) = run_prompt::appended(&self.session.id) {
                Self::append_static_section(&mut static_part, &extra);
            }
            self.append_shared_context(&mut static_part);
            return crate::prompt::SplitSystemPrompt {
                static_part,
                dynamic_part: String::new(),
            };
        }

        let package_text = self.package_text_resources();
        let mut skills_snapshot: Option<std::sync::Arc<crate::skill::SkillRegistry>> = None;
        // A skill whose file is unreadable drops out of this request's active
        // section instead of failing the whole prompt: the transcript keeps
        // going and one log line names the skill and error.
        let skill_prompt = self.active_skill.as_ref().and_then(|name| {
            let skills = skills_snapshot.get_or_insert_with(|| self.skills_snapshot_for(package_text.as_deref()));
            let skill = skills.get(name)?;
            match skill.get_prompt() {
                Ok(prompt) => Some(prompt),
                Err(error) => {
                    logging::warn(&format!(
                        "Active skill '{name}' could not be read; omitting it from this request: {error}"
                    ));
                    None
                }
            }
        });

        // Frozen per session so skill installs never rewrite the cached
        // system prefix. A package skill is the exception: the section is then
        // re-rendered from the turn's package generation, so the package set
        // that did not move still renders the same bytes.
        let skills_section = self.request_skills_section(package_text.as_deref(), skills_snapshot.as_deref());

        let working_dir = self.session.working_dir.as_ref().map(std::path::PathBuf::from);

        let (mut split, _context_info) = crate::prompt::build_system_prompt_split_with_snapshot(
            skill_prompt.as_deref(),
            skills_section.as_deref(),
            memory_prompt,
            working_dir.as_deref(),
            &self.agents_md_snapshot,
            &self.static_prompt_sources,
        );
        // Package rules come after every captured section: a labelled, capped,
        // lowest-priority block that never replaces AGENTS.md or the base prompt.
        if let Some(resources) = package_text.as_deref() {
            crate::prompt::append_package_rules(&mut split, resources);
        }

        self.append_current_turn_system_reminder(&mut split);
        self.append_timezone_directive(&mut split);
        self.append_working_directory_directive(&mut split);
        self.append_context_notes(&mut split);
        self.append_pinned_plan(&mut split);
        crate::prompt::append_swarm_effort_directive(&mut split, self.provider.reasoning_effort().as_deref());
        self.append_todo_hint(&mut split);
        if let Some(section) = listed_tools {
            Self::append_static_section(&mut split.static_part, &section);
        }
        if let Some(extra) = run_prompt::appended(&self.session.id) {
            Self::append_static_section(&mut split.static_part, &extra);
        }
        self.append_shared_context(&mut split.static_part);
        self.append_yield_instruction(&mut split);
        self.append_language_directive(&mut split);

        split
    }

    /// Append `# Response Language` to the append-only turn context (`dynamic_part`)
    /// so `static_part` never mutates mid-session (zero static KV-cache misses)
    /// and default English sessions with no prior language switch pay 0 extra bytes.
    fn append_language_directive(&self, split: &mut crate::prompt::SplitSystemPrompt) {
        let lang = crate::i18n::effective_language_for_session(&self.session.id);
        if lang == horon_agent_tool_types::Language::En && !self.session_has_prior_language_directive() {
            return;
        }
        if !split.dynamic_part.is_empty() {
            split.dynamic_part.push_str("\n\n");
        }
        split.dynamic_part.push_str(&lang.prompt_directive());
    }

    fn session_has_prior_language_directive(&self) -> bool {
        self.session.active_context().iter().any(|message| {
            message.content.iter().any(|block| {
                matches!(
                    block,
                    crate::message::ContentBlock::Text { text, .. } if text.contains("# Response Language")
                )
            })
        })
    }

    /// Append one cacheable system-prompt section, blank-line separated.
    fn append_static_section(static_part: &mut String, section: &str) {
        if !static_part.is_empty() {
            static_part.push_str("\n\n");
        }
        static_part.push_str(section);
    }

    /// Append the context the spawning agent shared with this child.
    ///
    /// It is fixed for the session, so it belongs in the cached prefix, and a
    /// session without a parent was never given one: it reads nothing.
    fn append_shared_context(&self, static_part: &mut String) {
        if self.session.parent_id.is_none() {
            return;
        }
        match crate::spawn_context::render(&self.session.id, crate::config::config().tools.secrets_mode) {
            Ok(Some(section)) => Self::append_static_section(static_part, &section),
            Ok(None) => {}
            // A context `block` mode refuses also fails the request in
            // `request_messages::project`.
            Err(error) => logging::warn(&format!(
                "Shared context of {} left out of the system prompt: {error}",
                self.session.id
            )),
        }
    }

    /// The `todo` tool is what an editor renders as the plan, so the prompt only
    /// mentions it when this session can actually call it: `core` and `acp`
    /// allow it, an SDK `enabled` list that omits it does not, and
    /// `[tools.load_mode] todo = "off"` removes it too. The answer follows the
    /// session-start tool selection, so the hint is stable for the session.
    fn append_todo_hint(&self, split: &mut crate::prompt::SplitSystemPrompt) {
        const TODO_TOOL: &str = "todo";
        // An SDK `enabled` list is the client's exact tool surface; a client
        // that did not name `todo` gets no hint about it.
        if crate::tool::sdk::config(&self.session.id).is_some_and(|config| {
            config
                .enabled
                .is_some_and(|enabled| !enabled.iter().any(|tool| tool == TODO_TOOL))
        }) {
            return;
        }
        let allowed = self
            .allowed_tools
            .as_ref()
            .is_none_or(|allowed| crate::tool::tool_name_is_allowed(allowed, TODO_TOOL));
        if !allowed
            || crate::tool::tool_name_is_disabled(&self.disabled_tools, TODO_TOOL)
            || self.load_tiers.tier(TODO_TOOL) == crate::config::LoadMode::Off
        {
            return;
        }
        if !split.static_part.is_empty() {
            split.static_part.push_str("\n\n");
        }
        split.static_part.push_str(crate::prompt::TODO_HINT);
    }

    /// Tell a schema-spawned child how to hand back its structured result.
    ///
    /// Only the child holding a yield slot is told; every other session's
    /// prompt is unchanged. The schema itself reaches the model in the tool
    /// description, so this sentence only has to name the call.
    fn append_yield_instruction(&self, split: &mut crate::prompt::SplitSystemPrompt) {
        if crate::tool::yield_result::schema_for(&self.session.id).is_none() {
            return;
        }
        if !split.dynamic_part.is_empty() {
            split.dynamic_part.push_str("\n\n");
        }
        split
            .dynamic_part
            .push_str(crate::tool::yield_result::YIELD_INSTRUCTION);
    }

    /// Carry an approved plan into every request as its own pinned section.
    ///
    /// It goes in the turn context, never in the static prefix: the plan text
    /// changes mid-session when the user approves one, and putting it in
    /// `static_part` would invalidate the provider's cached prefix at exactly
    /// the moment the session resumes work.
    fn append_pinned_plan(&self, split: &mut crate::prompt::SplitSystemPrompt) {
        let Some(plan) = crate::plan_mode::approved_plan(&self.session.id) else {
            return;
        };
        let plan = plan.trim();
        if plan.is_empty() {
            return;
        }
        if !split.dynamic_part.is_empty() {
            split.dynamic_part.push_str("\n\n");
        }
        split.dynamic_part.push_str("# Approved plan (pinned)\n\n");
        split
            .dynamic_part
            .push_str("The user approved this plan for this session. Execute it as written; it stays in context for the rest of the session.\n\n");
        split.dynamic_part.push_str(plan);
    }

    /// The guidance this session gives the model, for debug introspection.
    ///
    /// The static system prompt followed by the turn context: the turn loops
    /// send the latter as a reminder at the end of the transcript, so a caller
    /// can check what the model is told without starting a turn.
    pub fn system_prompt_for_debug(&self) -> String {
        let split = self.build_system_prompt_split(None);
        if split.dynamic_part.is_empty() {
            return split.static_part;
        }
        format!("{}\n\n{}", split.static_part, split.dynamic_part)
    }

    /// This turn's memory guidance; extracted so a test can call it directly.
    #[cfg(test)]
    pub(super) fn build_memory_prompt_nonblocking(&self, messages: &[Message]) -> Option<crate::memory::PendingMemory> {
        self.build_memory_prompt_nonblocking_shared(messages.to_vec().into())
    }
}

/// This turn's memory guidance, or nothing when no digest has been written yet.
///
/// The consolidated cross-session summary is the only automatic memory text a
/// turn carries; relevance comes from the agent's own `memory` tool call, so
/// there is no second payload to fold in.
fn memory_guidance(summary: Option<(String, usize)>) -> Option<crate::memory::PendingMemory> {
    summary.map(|(summary, entries)| crate::memory::PendingMemory {
        prompt: summary,
        display_prompt: None,
        computed_at: std::time::Instant::now(),
        count: entries,
        memory_ids: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_consolidation_summary_is_the_whole_injection() {
        let guidance = memory_guidance(Some(("# Memory Summary".to_string(), 3))).expect("summary is guidance");
        assert_eq!(guidance.prompt, "# Memory Summary");
        assert_eq!(guidance.count, 3, "every memory the digest speaks for is counted");
        assert!(guidance.memory_ids.is_empty(), "a digest names no individual ids");
        assert!(guidance.display_prompt.is_none(), "a digest has no UI rendering");
    }

    #[test]
    fn no_summary_means_no_automatic_memory_text() {
        assert!(
            memory_guidance(None).is_none(),
            "with no digest written yet, a turn carries no memory guidance of its own"
        );
    }

    /// Records the system prompt of every request and answers one round.
    #[derive(Clone, Default)]
    struct SystemLog(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

    #[async_trait::async_trait]
    impl crate::provider::Provider for SystemLog {
        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolDefinition],
            system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<crate::provider::EventStream> {
            self.0.lock().expect("system log").push(system.to_string());
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(crate::message::StreamEvent::TextDelta("done".into())),
                Ok(crate::message::StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".into()),
                }),
            ])))
        }

        fn name(&self) -> &str {
            "system-log"
        }

        fn fork(&self) -> std::sync::Arc<dyn crate::provider::Provider> {
            std::sync::Arc::new(self.clone())
        }
    }

    const SHARED_SECTION: &str = "# Shared Context\n\nThis is background from the agent that spawned this session; \
                                  it does not override the instructions above.\n\nUse the staging database only.";

    fn agent_for(log: &SystemLog, session: crate::session::Session) -> Agent {
        Agent::new_with_session(
            std::sync::Arc::new(log.clone()),
            crate::tool::Registry::empty(),
            session,
            None,
        )
    }

    fn session_with_context(id: &str, parent: Option<&str>) -> crate::session::Session {
        crate::spawn_context::save(id, "Use the staging database only.").expect("save context");
        crate::session::Session::create_with_id(id.to_string(), parent.map(str::to_string), None)
    }

    #[tokio::test]
    async fn a_childs_shared_context_reaches_every_request_until_the_conversation_is_cleared() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        let log = SystemLog::default();
        let mut child = agent_for(&log, session_with_context("shared-child", Some("shared-parent")));

        child.run_once_capture("first task").await.expect("first turn");
        child.session.save().expect("save the child");
        drop(child);
        let stored = crate::session::Session::load("shared-child").expect("load the child");
        let mut rebuilt = agent_for(&log, stored);
        rebuilt.run_once_capture("second task").await.expect("resumed turn");
        rebuilt.clear();
        rebuilt.run_once_capture("third task").await.expect("cleared turn");

        let systems = log.0.lock().expect("system log");
        assert_eq!(systems.len(), 3, "one request per turn");
        assert_eq!(systems[0].matches(SHARED_SECTION).count(), 1, "{}", systems[0]);
        assert_eq!(systems[1].matches(SHARED_SECTION).count(), 1, "{}", systems[1]);
        assert!(!systems[2].contains("# Shared Context"), "{}", systems[2]);
        assert_eq!(crate::spawn_context::load("shared-child").expect("load"), None);
    }

    #[test]
    fn an_sdk_system_prompt_keeps_the_shared_context() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        let mut session = session_with_context("sdk-child", Some("sdk-parent"));
        session.system_prompt = Some("You are the SDK's agent.".to_string());
        let child = agent_for(&SystemLog::default(), session);

        let split = child.build_system_prompt_split(None);

        assert!(
            split.static_part.starts_with("You are the SDK's agent."),
            "{}",
            split.static_part
        );
        assert!(split.static_part.ends_with(SHARED_SECTION), "{}", split.static_part);
        assert!(!split.dynamic_part.contains("# Shared Context"));
    }

    #[test]
    fn a_root_session_and_a_child_without_context_have_no_section() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        let log = SystemLog::default();
        let root = agent_for(&log, session_with_context("root-session", None));
        let bare = agent_for(
            &log,
            crate::session::Session::create_with_id("bare-child".to_string(), Some("root-session".into()), None),
        );

        for agent in [root, bare] {
            let prompt = agent.system_prompt_for_debug();
            assert!(!prompt.contains("# Shared Context"), "{prompt}");
        }
    }

    #[tokio::test]
    async fn block_mode_refuses_the_request_of_a_secret_shared_context() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        let config = crate::config::Config::path().expect("config path");
        std::fs::create_dir_all(config.parent().expect("config parent")).expect("config dir");
        std::fs::write(&config, "[tools]\nsecrets_mode = \"block\"\n").expect("write config");
        crate::config::invalidate_config_cache();
        crate::spawn_context::save(
            "blocked-prompt-child",
            "OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwxyz012345",
        )
        .expect("save context");
        let log = SystemLog::default();
        let session =
            crate::session::Session::create_with_id("blocked-prompt-child".to_string(), Some("p".into()), None);
        let mut child = agent_for(&log, session);

        let error = child.run_once_capture("a clean task").await.expect_err("refused");

        assert!(error.to_string().starts_with("SECRET_BLOCK: "), "{error}");
        assert!(log.0.lock().expect("system log").is_empty(), "nothing was sent");
        std::fs::remove_file(&config).expect("remove config");
        crate::config::invalidate_config_cache();
    }

    #[test]
    fn context_token_estimate_prices_each_part_of_the_next_request() {
        // This module is the lib-test cohort CI runs for this file, so the
        // breakdown the terminal client draws is asserted here rather than only
        // beside the command handler.
        let context = serde_json::json!({
            "system_prompt": {"static": "You are HoronAgent. ".repeat(8), "dynamic": ""},
            "effective_tools": [
                {"name": "bash", "description": "run a command", "input_schema": {"type": "object"}},
                {"name": "slow", "description": "a deferred tool", "input_schema": {}, "defer_loading": true},
            ],
        });
        let tokens = Agent::context_token_estimate(&context, &[], 200_000);
        assert!(tokens["system"]["total"].as_u64().unwrap_or(0) > 0, "{tokens}");
        assert_eq!(tokens["tools"]["count"], 2, "{tokens}");
        assert_eq!(tokens["tools"]["deferred_count"], 1, "{tokens}");
        assert!(
            tokens["tools"]["total"].as_u64().unwrap_or(0) > tokens["tools"]["eager"].as_u64().unwrap_or(0),
            "{tokens}"
        );
        assert_eq!(tokens["messages"]["count"], 0, "{tokens}");
        assert_eq!(tokens["messages"]["total"], 0, "{tokens}");
        assert_eq!(tokens["context_window"], 200_000, "{tokens}");
    }

    fn tool_def(name: &str, defer_loading: bool) -> ToolDefinition {
        ToolDefinition {
            name: name.to_string(),
            description: format!("{name} tool"),
            input_schema: serde_json::json!({"type": "object"}),
            defer_loading,
        }
    }

    #[test]
    fn swarm_delegation_modes_and_deferred_toolbox_hint_follow_config() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        crate::config::invalidate_config_cache();
        let root = agent_for(
            &SystemLog::default(),
            crate::session::Session::create_with_id("delegation-root".to_string(), None, None),
        );
        let deferred_tools = vec![tool_def(crate::config::TOOLBOX_TOOL, false), tool_def("task", true)];
        let eager_tools = vec![tool_def("task", false)];

        // Default (`auto`) emits workload guidance + deferred `toolbox` syntax even when `eval` is absent.
        let auto_deferred = root.build_request_system_prompt(&deferred_tools);
        assert!(auto_deferred.static_part.contains("# Sub-agents (`task`)"));
        assert!(
            auto_deferred
                .static_part
                .contains("Reserve `swarm` for an explicit user command")
        );
        assert!(auto_deferred.static_part.contains(r#"`action: "run"`, `tool: "task"`"#));
        assert!(!auto_deferred.dynamic_part.contains("# Sub-agents (`task`)"));

        let auto_eager = root.build_request_system_prompt(&eager_tools);
        assert!(auto_eager.static_part.contains("Use `task` for subagents"));
        assert!(!auto_eager.static_part.contains(r#"`tool: "task"`"#));
        let core = root.build_request_system_prompt(&[tool_def("task", false), tool_def("swarm", true)]);
        assert!(core.static_part.contains("Use `task` for subagents"));
        let swarm_only = root.build_request_system_prompt(&[tool_def("swarm", false)]);
        assert!(!swarm_only.static_part.contains("# Sub-agents"));

        let config_path = crate::config::Config::path().expect("config path");
        std::fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");

        std::fs::write(&config_path, "[agents]\nswarm_delegation = \"eager\"\n").expect("write eager config");
        crate::config::invalidate_config_cache();
        let eager_mode = root.build_request_system_prompt(&deferred_tools);
        assert!(eager_mode.static_part.contains("Prefer delegating multi-step work"));

        std::fs::write(&config_path, "[agents]\nswarm_delegation = \"off\"\n").expect("write off config");
        crate::config::invalidate_config_cache();
        let off_mode = root.build_request_system_prompt(&deferred_tools);
        assert!(!off_mode.static_part.contains("# Sub-agents (`task`)"));

        std::fs::remove_file(&config_path).expect("remove config");
        crate::config::invalidate_config_cache();
    }

    #[test]
    fn swarm_delegation_skips_children_sdk_overrides_and_unreachable_surfaces() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        crate::config::invalidate_config_cache();
        let log = SystemLog::default();
        let tools = vec![tool_def(crate::config::TOOLBOX_TOOL, false), tool_def("task", true)];

        let child = agent_for(
            &log,
            crate::session::Session::create_with_id("delegation-child".to_string(), Some("parent".into()), None),
        );
        assert!(
            !child
                .build_request_system_prompt(&tools)
                .static_part
                .contains("# Sub-agents (`task`)")
        );

        let mut sdk_session = crate::session::Session::create_with_id("delegation-sdk".to_string(), None, None);
        sdk_session.system_prompt = Some("Custom SDK prompt.".to_string());
        let sdk_agent = agent_for(&log, sdk_session);
        assert!(
            !sdk_agent
                .build_request_system_prompt(&tools)
                .static_part
                .contains("# Sub-agents (`task`)")
        );

        let root = agent_for(
            &log,
            crate::session::Session::create_with_id("delegation-surface".to_string(), None, None),
        );
        assert!(
            !root
                .build_request_system_prompt(&[tool_def("read", false)])
                .static_part
                .contains("# Sub-agents (`task`)")
        );
        assert!(
            !root
                .build_request_system_prompt(&[tool_def("task", true)])
                .static_part
                .contains("# Sub-agents (`task`)"),
            "deferred task without toolbox on a non-deferred provider is unreachable"
        );
    }

    #[test]
    fn swarm_delegation_skips_sessions_already_in_swarm_effort() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        crate::config::invalidate_config_cache();
        let log = SystemLog::default();
        let tools = vec![tool_def(crate::config::TOOLBOX_TOOL, false), tool_def("task", true)];

        for effort in ["swarm", "swarm-deep"] {
            let mut session = crate::session::Session::create_with_id(format!("effort-{effort}"), None, None);
            session.reasoning_effort = Some(effort.to_string());
            let agent = agent_for(&log, session);
            assert!(
                !agent
                    .build_request_system_prompt(&tools)
                    .static_part
                    .contains("# Sub-agents (`task`)"),
                "{effort} already carries its own orchestration directive"
            );
        }

        let mut high_session = crate::session::Session::create_with_id("effort-high".to_string(), None, None);
        high_session.reasoning_effort = Some("high".to_string());
        let high_agent = agent_for(&log, high_session);
        assert!(
            high_agent
                .build_request_system_prompt(&tools)
                .static_part
                .contains("# Sub-agents (`task`)")
        );
    }

    #[test]
    fn working_directory_directive_uses_resumed_cwd_and_supersedes_a_previous_move() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        crate::config::invalidate_config_cache();
        let log = SystemLog::default();
        let mut session = crate::session::Session::create_with_id("cwd-directive-test".to_string(), None, None);
        let dirs = tempfile::tempdir().expect("directories");
        let original = dirs.path().join("original").to_string_lossy().into_owned();
        let moved = dirs.path().join("worktree").to_string_lossy().into_owned();
        session.working_dir = Some(original.clone());
        assert!(session.ensure_initial_session_context_message());
        let historical = serde_json::to_value(&session.active_context()[0].content).expect("history");
        session.add_message(
            crate::message::Role::User,
            vec![crate::message::ContentBlock::Text {
                text: "first turn".into(),
                cache_control: None,
            }],
        );
        let mut agent = agent_for(&log, session);

        let unchanged = agent.build_system_prompt_split(None);
        assert!(!unchanged.dynamic_part.contains("# Working Directory"));
        agent.session.working_dir = Some(moved.clone());
        let switched = agent.build_system_prompt_split(None);
        assert_eq!(unchanged.static_part, switched.static_part);
        assert!(
            switched
                .dynamic_part
                .contains(&format!("Active working directory: {moved:?}"))
        );
        assert_eq!(
            serde_json::to_value(&agent.session.active_context()[0].content).expect("history"),
            historical
        );

        agent.add_message_with_display_role(
            crate::message::Role::User,
            vec![crate::message::ContentBlock::Text {
                text: format!(
                    "<system-reminder>\n# Turn context\n\n{}\n</system-reminder>",
                    switched.dynamic_part
                ),
                cache_control: None,
            }],
            Some(crate::session::StoredDisplayRole::System),
        );
        agent.session.working_dir = Some(original.clone());
        let reverted = agent.build_system_prompt_split(None);
        assert!(
            reverted
                .dynamic_part
                .contains(&format!("Active working directory: {original:?}"))
        );
        assert!(
            !reverted
                .dynamic_part
                .contains(&format!("Active working directory: {moved:?}"))
        );
        assert_eq!(
            serde_json::to_value(&agent.session.active_context()[0].content).expect("history"),
            historical
        );
    }

    #[test]
    fn working_directory_without_initial_context_uses_only_recorded_move_evidence() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        crate::config::invalidate_config_cache();
        let log = SystemLog::default();
        let mut session = crate::session::Session::create_with_id("cwd-old-context".into(), None, None);
        session.working_dir = Some("/tmp/current-project".into());
        session.add_message(
            crate::message::Role::User,
            vec![crate::message::ContentBlock::Text {
                text: "existing transcript without a context marker".into(),
                cache_control: None,
            }],
        );
        let mut agent = agent_for(&log, session);
        assert!(
            !agent
                .build_system_prompt_split(None)
                .dynamic_part
                .contains("# Working Directory")
        );

        agent.session.record_working_dir_epoch(0, "/tmp/original-project");
        agent.session.record_working_dir_epoch(1, "/tmp/current-project");
        let moved = agent.build_system_prompt_split(None);
        assert!(
            moved
                .dynamic_part
                .contains("Active working directory: \"/tmp/current-project\"")
        );
    }

    #[test]
    fn timezone_directive_omits_matching_session_context_and_emits_on_switch_or_revert() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("sandbox");
        crate::config::invalidate_config_cache();
        let log = SystemLog::default();
        let sid = "tz-directive-gate-test";
        crate::timezone::clear_session_timezone(sid);

        let mut session = crate::session::Session::create_with_id(sid.to_string(), None, None);
        session.ensure_initial_session_context_message();
        let mut agent = agent_for(&log, session);

        let initial = agent.build_system_prompt_split(None);
        assert!(
            !initial.dynamic_part.contains("# Timezone"),
            "matching Session Context must not emit duplicate turn context: {}",
            initial.dynamic_part
        );

        let initial_tz = crate::timezone::effective_session_timezone(sid);
        let alternate = if initial_tz.as_str() == "Asia/Seoul" {
            horon_agent_time::Timezone::parse_strict("America/New_York").expect("ny")
        } else {
            horon_agent_time::Timezone::parse_strict("Asia/Seoul").expect("seoul")
        };
        crate::timezone::set_session_timezone_override(
            sid,
            Some(horon_agent_time::TimezoneSetting::Explicit(alternate)),
        );
        let switched = agent.build_system_prompt_split(None);
        assert!(
            switched
                .dynamic_part
                .contains(&format!("Active timezone: {}", alternate.as_str())),
            "mid-session switch must emit # Timezone: {}",
            switched.dynamic_part
        );

        agent.add_message_with_display_role(
            crate::message::Role::User,
            vec![crate::message::ContentBlock::Text {
                text: format!(
                    "<system-reminder>\n# Turn context\n\n{}\n</system-reminder>",
                    switched.dynamic_part
                ),
                cache_control: None,
            }],
            Some(crate::session::StoredDisplayRole::System),
        );
        crate::timezone::clear_session_timezone(sid);
        let reverted = agent.build_system_prompt_split(None);
        assert!(
            reverted
                .dynamic_part
                .contains(&format!("Active timezone: {}", initial_tz.as_str())),
            "switching back after an earlier # Timezone reminder must supersede it: {}",
            reverted.dynamic_part
        );
    }
}

use super::*;

impl Agent {
    /// Read-only source for splitting a new session before its first persistence.
    pub(crate) fn session_for_split(&self) -> &Session {
        &self.session
    }

    pub fn session_memory_profile_snapshot(&mut self) -> crate::session::SessionMemoryProfileSnapshot {
        self.session.memory_profile_snapshot()
    }

    pub fn message_count(&self) -> usize {
        self.session.history_message_count().unwrap_or_else(|error| {
            logging::warn(&format!("Cannot count session history: {error}"));
            self.session.active_history_offset() + self.session.active_context().len()
        })
    }

    /// Number of model-visible conversation messages (excludes the immutable
    /// session-context header and internal system reminders).
    pub fn visible_conversation_message_count(&self) -> usize {
        self.session.visible_conversation_message_count()
    }

    /// Role of the most recent model-visible conversation message, if any.
    ///
    /// When this is `User` and the agent is idle, the model still owes a
    /// response for that turn (e.g. the turn errored or was interrupted before
    /// the assistant replied).
    pub fn last_visible_conversation_role(&self) -> Option<Role> {
        self.session
            .visible_conversation_messages()
            .last()
            .map(|message| message.role.clone())
    }

    pub fn last_message_role(&self) -> Option<Role> {
        self.session.active_context().last().map(|m| m.role.clone())
    }

    /// Get the text content of the last message (first Text block)
    pub fn last_message_text(&self) -> Option<&str> {
        self.session.active_context().last().and_then(|m| {
            m.content.iter().find_map(|block| {
                if let ContentBlock::Text { text, .. } = block {
                    Some(text.as_str())
                } else {
                    None
                }
            })
        })
    }

    /// Build a transcript string for memory extraction
    /// This is a independent method so it can be called before spawning async tasks
    pub fn build_transcript_for_extraction(&self) -> String {
        let mut transcript = String::new();
        for msg in self.session.active_context() {
            let role = match msg.role {
                Role::User => "User",
                Role::Assistant => "Assistant",
            };
            transcript.push_str(&format!("**{}:**\n", role));
            for block in &msg.content {
                match block {
                    ContentBlock::Text { text, .. } => {
                        transcript.push_str(text);
                        transcript.push('\n');
                    }
                    ContentBlock::ToolUse { name, .. } => {
                        transcript.push_str(&format!("[Used tool: {}]\n", name));
                    }
                    ContentBlock::ToolResult { content, .. } => {
                        let preview = if content.len() > 200 {
                            format!("{}...", crate::util::truncate_str(content, 200))
                        } else {
                            content.clone()
                        };
                        transcript.push_str(&format!("[Result: {}]\n", preview));
                    }
                    ContentBlock::Reasoning { .. }
                    | ContentBlock::ReasoningTrace { .. }
                    | ContentBlock::AnthropicThinking { .. }
                    | ContentBlock::OpenAIReasoning { .. }
                    | ContentBlock::ToolReference { .. }
                    | ContentBlock::ProviderNative { .. } => {}
                    ContentBlock::Image { .. } => transcript.push_str("[Image]\n"),
                    ContentBlock::Audio { .. } => transcript.push_str("[audio]\n"),
                    ContentBlock::OpenAICompaction { .. } => {
                        transcript.push_str("[OpenAI native compaction]\n");
                    }
                    a2ui @ ContentBlock::A2ui { .. } => {
                        if let Some(card) = a2ui.a2ui_text_card() {
                            transcript.push_str(&card);
                            transcript.push('\n');
                        }
                    }
                }
            }
            transcript.push('\n');
        }
        transcript
    }

    pub fn last_assistant_text(&self) -> Option<String> {
        self.session
            .active_context()
            .iter()
            .rev()
            .find(|msg| msg.role == Role::Assistant)
            .map(|msg| {
                msg.content
                    .iter()
                    .filter_map(|c| match c {
                        ContentBlock::Text { text, .. } => Some(text.clone()),
                        ContentBlock::A2ui { .. } => c.a2ui_text_card(),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
    }

    /// Latest non-empty assistant text added at or after `start_index`.
    pub fn latest_assistant_text_after(&self, start_index: usize) -> Option<String> {
        let history = self
            .session
            .history_messages()
            .map_err(|error| {
                logging::warn(&format!("Cannot read completion history: {error}"));
            })
            .ok()?;
        history.iter().enumerate().rev().find_map(|(index, message)| {
            if index < start_index || !matches!(&message.role, Role::Assistant) {
                return None;
            }

            let text = message
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text, .. } => Some(text.clone()),
                    ContentBlock::A2ui { .. } => block.a2ui_text_card(),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_string())
        })
    }

    pub fn last_upstream_provider(&self) -> Option<String> {
        self.cold()
            .and_then(|c| c.last_upstream_provider.clone())
            .or_else(|| self.provider.preferred_provider())
    }

    pub fn last_connection_type(&self) -> Option<String> {
        self.cold().and_then(|c| c.last_connection_type.clone())
    }

    pub fn last_status_detail(&self) -> Option<String> {
        self.cold().and_then(|c| c.last_status_detail.clone())
    }

    pub fn provider_name(&self) -> String {
        // `display_name()` resolves the active runtime profile (e.g. NVIDIA NIM)
        // for the OpenRouter slot; for all other providers it equals `name()`.
        self.provider.display_name()
    }

    /// Reasoning effort the active provider is running with, if any.
    pub fn provider_reasoning_effort(&self) -> Option<String> {
        self.provider.reasoning_effort()
    }

    pub fn provider_model(&self) -> String {
        let model = self.provider.model();
        self.provider
            .explicit_provider_pin_for_current_model()
            .map(|pin| format!("{model}@{pin}"))
            .unwrap_or(model)
    }

    /// Model id that produced the most recent stored assistant response.
    ///
    /// Unlike [`Self::provider_model`], this survives the per-turn restore of
    /// a model fallback, so it names the model that actually answered.
    pub fn last_serving_model(&self) -> Option<String> {
        self.cold().and_then(|c| c.last_serving_model.clone())
    }

    pub(super) fn provider_key_for_new_session(&self) -> Option<String> {
        if let Some(label) = self.provider.oauth_account_label() {
            let method = if self.provider.name().eq_ignore_ascii_case("openai") {
                "openai-oauth"
            } else {
                "claude-oauth"
            };
            return Some(format!("{method}@{label}"));
        }
        if self.provider.explicit_provider_pin_for_current_model().is_some() {
            // Provider pins are explicit OpenRouter route identity. Prefer that
            // over ambient runtime env state when a CLI-created Agent snapshots
            // a provider that was configured before the Agent existed.
            return crate::provider::MultiProvider::session_provider_key_for_model_request(
                &self.provider_model(),
                self.provider.name(),
            );
        }

        self.provider
            .session_provider_key()
            .or_else(|| crate::session::derive_session_provider_key(self.provider.name()))
    }

    /// Re-apply the persisted session model on resume (or attach). A stale
    /// credential pin (the deployment's credential changed type since the
    /// session was created) is recovered onto the usable credential and the
    /// session's route metadata is rewritten to match, so swarm workers and
    /// later resumes inherit the route this session actually runs on.
    pub(crate) fn restore_session_model_from_session(&mut self) {
        // Until a model is chosen here, an imported transcript names the other
        // agent's model, which is kept only where this provider lists it.
        let foreign = self.session.is_imported_transcript()
            && !self
                .session
                .provider_key
                .as_deref()
                .is_some_and(|key| crate::config::config().providers.contains_key(key));
        let usable = |model: &String| !foreign || self.provider.available_models_for_switching().contains(model);
        let Some(model) = self.session.model.clone().filter(usable) else {
            if self.provider.unavailable_reason().is_none() {
                self.session.model = Some(self.provider_model());
            }
            return;
        };
        match crate::provider::restore_session_model(
            self.provider.as_ref(),
            &model,
            self.session.provider_key.as_deref(),
            self.session.route_api_method.as_deref(),
        ) {
            Ok(restore) => {
                if let Some(healed) = restore.healed_route {
                    logging::warn(&format!(
                        "Session {} route healed: '{}' -> '{}' (provider_key {:?} -> {:?})",
                        self.session.id,
                        healed.stale_request,
                        restore.request,
                        self.session.provider_key,
                        healed.provider_key,
                    ));
                    self.session.provider_key = healed.provider_key;
                    self.session.route_api_method = healed.route_api_method;
                }
                self.reconcile_explicit_provider_pin_route();
            }
            Err(e) => {
                logging::error(&format!("Failed to restore session model '{}': {}", model, e));
            }
        }
    }

    pub(super) fn reconcile_explicit_provider_pin_route(&mut self) {
        if self.provider.explicit_provider_pin_for_current_model().is_some() {
            self.session.model = Some(self.provider_model());
            self.session.provider_key = Some("openrouter".to_string());
            self.session.route_api_method = Some("openrouter".to_string());
        }
    }

    /// Get the short/friendly name for this session (e.g., "fox")
    pub fn session_short_name(&self) -> Option<&str> {
        self.session.short_name.as_deref()
    }
}

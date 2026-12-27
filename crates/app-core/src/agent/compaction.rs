use super::*;

/// One-line notice a model-requested rollover leaves where a summary would be.
///
/// The boundary carries no generated summary, so this text stands in its place
/// in the provider projection. It has to name `history://current`: the covered
/// messages are still stored, and that URL is the only way back to them. The
/// working notes stay in the turn context, not here.
pub(super) const CONTEXT_ROLLOVER_MARKER: &str = "The model rolled this session's context over: earlier turns are out of the active context but stored in full at history://current, and the working notes in the turn context hold the state to continue from.";

/// Index of the newest user message that carries text and no tool result.
///
/// A rollover boundary starts the active context here. It must never land on a
/// tool-result message: the call that produced the result would sit before the
/// boundary, the result would replay as an orphan pair, and the session
/// projection rejects that transcript. A `<system-reminder>` message (the turn
/// context, a memory summary) is the harness speaking, not a user turn.
fn last_user_turn_start(messages: &[crate::session::StoredMessage]) -> Option<usize> {
    messages
        .iter()
        .rposition(|message| crate::compaction::pruning::is_turn_start_content(&message.role, &message.content))
}

impl Agent {
    /// Apply a rollover the model asked for with `new_context`, if one is due.
    ///
    /// The tool only records the request; a tool round cannot rebuild its own
    /// transcript, because the assistant message that called it and the results
    /// still to come belong to the same turn. Both turn loops reach this through
    /// the turn settle step once the transcript is final.
    ///
    /// The rebuild is a compaction boundary over every message before the
    /// newest user turn. No summary is generated: the boundary carries
    /// `CONTEXT_ROLLOVER_MARKER`, or a text summary the session already had
    /// followed by it, so the next request is the marker, that user message,
    /// and a fresh turn context with the working notes. Nothing is
    /// removed from the stored transcript: `history://current` still serves all
    /// of it.
    ///
    /// One request is one rollover. Calling the tool twice in a turn leaves one
    /// pending request, and the second call is consumed by the same boundary.
    pub(super) fn apply_pending_context_rollover(&mut self) {
        let session_id = self.session.id.clone();
        if !crate::tool::new_context::rollover_pending(&session_id) {
            return;
        }
        let Some(boundary) = last_user_turn_start(self.session.active_context()) else {
            crate::tool::new_context::clear_rollover(&session_id);
            return;
        };
        // The active context already starts at the newest user turn, or a summary
        // already covers part of that turn: there is nothing to drop, and the
        // request is finished.
        let offset = self.session.active_history_offset();
        let covered = self
            .session
            .compaction
            .as_ref()
            .map_or(0, |state| state.compacted_count);
        if boundary == 0 || covered > offset + boundary {
            crate::tool::new_context::clear_rollover(&session_id);
            return;
        }
        let active_len = self.session.active_context().len();
        // A text summary the model already had keeps describing everything the
        // new boundary now covers, so it stays in front of the marker. A
        // provider-native window is dropped instead: advancing the boundary
        // past it would replay an opaque payload the server built for the
        // earlier coverage.
        let prior_summary = self
            .session
            .compaction
            .as_ref()
            .filter(|state| !state.is_native())
            .map(|state| state.summary_text.trim().to_string())
            .filter(|text| !text.is_empty());
        let summary_text = match prior_summary {
            Some(prior) => format!("{prior}\n\n{CONTEXT_ROLLOVER_MARKER}"),
            None => CONTEXT_ROLLOVER_MARKER.to_string(),
        };
        let state = crate::session::StoredCompactionState {
            summary_text,
            covers_up_to_turn: offset + boundary,
            original_turn_count: offset + active_len,
            compacted_count: boundary,
            ..Default::default()
        };

        let compaction = self.registry.compaction();
        let Ok(mut manager) = compaction.try_write() else {
            // Leave the request pending: the boundary still applies, it just
            // waits for a turn whose manager lock is free.
            logging::warn("[compaction/rollover] deferred: compaction manager lock busy");
            return;
        };
        self.spawn_memory_compaction_flush();
        manager.set_budget(self.provider.context_window());
        manager.restore_persisted_stored_state_with(&state, self.session.active_context());
        // Persisting the state rewrites the stored boundary and refreshes the
        // resident active context to the messages after it.
        self.sync_session_compaction_state_from_manager(&mut manager);
        self.session.set_compaction_generation(manager.generation());
        crate::tool::new_context::clear_rollover(&session_id);
        self.note_compaction_applied();
        logging::info(&format!(
            "[compaction/rollover] session {} rolled over at message {} of {} ({} kept)",
            session_id,
            offset + boundary,
            offset + active_len,
            active_len - boundary,
        ));
    }

    /// Mark this agent as living inside the persistent serve/api-bridge daemon.
    /// Only such agents run idle background compaction.
    pub fn set_persistent_runtime(&mut self, persistent: bool) {
        self.persistent_runtime = persistent;
        crate::tool::bind_task_parent(
            &self.session,
            &self.provider,
            self.persistent_runtime,
            &self.soft_interrupt_queue,
        );
    }

    pub fn persistent_runtime(&self) -> bool {
        self.persistent_runtime
    }

    /// Invalidate any in-flight compaction result built on the transcript as it
    /// was before this mutation (rewind, clear, revision, import, model change).
    pub fn note_transcript_mutation(&mut self, reason: crate::compaction::jobs::CancelReason) {
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            manager.invalidate_generation(reason);
        }
        // Earlier `read` output may no longer be in the transcript.
        crate::tool::read_state::forget_session(&self.session.id);
    }

    /// Cancel a running compaction job (shutdown, reset) without touching the
    /// generation: the result is discarded either way.
    pub fn cancel_background_compaction(&mut self, reason: crate::compaction::jobs::CancelReason) {
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            manager.cancel_pending(reason);
        }
    }

    /// Cheap pre-check for an idle job: can one start at all, judged from
    /// manager counters and the resident message count?
    ///
    /// Nothing here touches message bodies, so a turn that cannot compact never
    /// pays for building the provider projection.
    fn idle_compaction_may_start(&self, manager: &crate::compaction::CompactionManager) -> bool {
        if manager.is_compacting() || manager.strategy().is_native() || manager.context_budget().is_none() {
            return false;
        }
        let total = self.session.active_context().len();
        let active_len = total.saturating_sub(manager.compacted_count().min(total));
        active_len > crate::compaction::MIN_TURNS_TO_KEEP
    }

    /// Attempt to start an idle background compaction job.
    ///
    /// Only persistent serve/api-bridge agents qualify, only at >=50% context
    /// fill, and only with no job already in flight. Returns whether a job
    /// started.
    ///
    /// The manager lock and its own gate are taken before the provider context
    /// is materialized, and the gate reads a borrowed slice: a contended lock or
    /// a declined start costs no clone of the transcript.
    pub fn maybe_start_idle_compaction(&mut self) -> bool {
        if !self.persistent_runtime || !self.provider.uses_horon_agent_compaction() {
            return false;
        }
        let persistent = self.persistent_runtime;
        let compaction = self.registry.compaction();
        let Ok(mut manager) = compaction.try_write() else {
            return false;
        };
        if !self.idle_compaction_may_start(&manager) {
            return false;
        }
        let fingerprint = (
            self.session.provider_context_cache_key(),
            manager.generation(),
            manager.context_budget().map(|budget| budget.threshold_tokens),
        );
        if self.idle_compaction_refused_fingerprint == Some(fingerprint) {
            return false;
        }
        let refusal = {
            let provider_messages = self.session.provider_messages();
            manager.background_start_refusal(crate::compaction::jobs::JobTrigger::Idle, persistent, provider_messages)
        };
        if let Some(refusal) = refusal {
            if matches!(
                refusal,
                crate::compaction::jobs::StartRefusal::BelowIdleUsage
                    | crate::compaction::jobs::StartRefusal::BelowLead
                    | crate::compaction::jobs::StartRefusal::NoPlan
            ) {
                self.idle_compaction_refused_fingerprint = Some(fingerprint);
            }
            logging::info(&format!(
                "[compaction/job] idle start pre-check refused reason={}",
                refusal.as_str()
            ));
            return false;
        }
        self.idle_compaction_refused_fingerprint = None;
        let provider = self.provider.fork();
        let provider_messages = self.session.messages_for_provider_ref();
        let started = manager.maybe_start_idle_compaction_with(provider_messages, provider, persistent);
        if started {
            self.spawn_memory_compaction_flush();
        }
        self.session.set_compaction_generation(manager.generation());
        started
    }

    pub(super) fn note_compaction_applied(&mut self) {
        // The compacted view no longer holds the results the ledger named.
        self.session.pruned_tool_results.clear();
        self.cache_tracker.reset();
        self.kv_cache_monitor.reset();
        self.locked_tools = None;
        self.provider_session_id = None;
        self.session.provider_session_id = None;
        // Compacted `read` output is no longer verbatim in context.
        crate::tool::read_state::forget_session(&self.session.id);
        self.advisor_history_rewritten();
        crate::otel::compacted(&self.session.id);
    }

    pub fn poll_compaction_completion_event(&mut self) -> Option<CompactionEvent> {
        let compaction = self.registry.compaction();
        // Manager first: a contended lock must not materialize the context.
        let Ok(mut manager) = compaction.try_write() else {
            return None;
        };
        // The poll only reads the transcript (boundary clamp and recovery), so
        // it takes the borrowed projection instead of an owned copy.
        let event = {
            let provider_messages = self.session.messages_for_provider_ref();
            manager.poll_compaction_event_with(provider_messages)
        };

        if event.is_some() {
            self.sync_session_compaction_state_from_manager(&mut manager);
            self.note_compaction_applied();
            self.session.set_compaction_generation(manager.generation());
            self.persist_session_best_effort("compaction completion");
        }

        event
    }

    /// Whether a summary of older messages is being written right now.
    pub async fn compaction_in_flight(&self) -> bool {
        self.registry.compaction().read().await.is_compacting()
    }

    /// Wait up to `limit` for the running compaction job and commit its boundary.
    ///
    /// A finished job is picked up by the next request. A one-shot run has none
    /// after its answer, so its summary would be paid for and lost, and the next
    /// run over the same session would ask for it again.
    pub async fn finish_background_compaction(&mut self, limit: std::time::Duration) {
        let deadline = tokio::time::Instant::now() + limit;
        while self.compaction_in_flight().await {
            if self.poll_compaction_completion_event().is_some() {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                logging::warn(&format!(
                    "[compaction/job] not finished {}s after the run's answer; its summary is lost",
                    limit.as_secs()
                ));
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    pub fn request_manual_compaction(&mut self) -> (String, bool) {
        if !self.provider.supports_compaction() {
            return (
                "Manual compaction is not available for this provider.".to_string(),
                false,
            );
        }

        let provider = self.provider.fork();
        let messages = self.session.messages_for_provider_ref();
        let compaction = self.registry.compaction();

        match compaction.try_write() {
            Ok(mut manager) => {
                let stats = manager.stats_with(messages);
                let status_msg = format!(
                    "**Context Status:**\n\
                    • Messages: {} (active), {} (total history)\n\
                    • Token usage: ~{}k (estimate ~{}k) / {}k ({:.1}%)\n\
                    • Has summary: {}\n\
                    • Compacting: {}",
                    stats.active_messages,
                    stats.total_turns,
                    stats.effective_tokens / 1000,
                    stats.token_estimate / 1000,
                    manager.token_budget() / 1000,
                    stats.context_usage * 100.0,
                    if stats.has_summary { "yes" } else { "no" },
                    if stats.is_compacting { "in progress..." } else { "no" }
                );

                match manager.force_compact_with(messages, provider) {
                    Ok(()) => {
                        self.spawn_memory_compaction_flush();
                        (
                            format!(
                                "{}\n\n📦 **Compacting context** (manual) — summarizing older messages in the background to stay within the context window.\n\
                                The summary will be applied automatically when ready.",
                                status_msg
                            ),
                            true,
                        )
                    }
                    Err(reason) => (format!("{status_msg}\n\n⚠ **Cannot compact:** {reason}"), false),
                }
            }
            Err(_) => ("⚠ Cannot access compaction manager (lock held)".to_string(), false),
        }
    }

    fn is_context_limit_error(error: &str) -> bool {
        let lower = error.to_lowercase();
        lower.contains("context length")
            || lower.contains("context window")
            || lower.contains("maximum context")
            || lower.contains("max context")
            || lower.contains("token limit")
            || lower.contains("too many tokens")
            || lower.contains("prompt is too long")
            || lower.contains("input is too long")
            || lower.contains("request too large")
            || lower.contains("length limit")
            || lower.contains("maximum tokens")
            || (lower.contains("exceeded") && lower.contains("tokens"))
    }

    /// Best-effort emergency recovery after a context-limit error.
    ///
    /// Performs a synchronous hard compaction and resets provider session state,
    /// allowing the caller to retry the same turn immediately.
    pub(super) fn try_auto_compact_after_context_limit(&mut self, error: &str) -> bool {
        if crate::provider::openai_request::is_openai_encrypted_content_too_large_error(error)
            && self.try_recover_oversized_openai_native_compaction()
        {
            return true;
        }
        // A provider HTTP 413 ("request too large") is a *byte-size* failure
        // driven by inline base64 images, not a token-context overflow. Token
        // accounting deliberately undercounts images, so ordinary compaction
        // would not shrink the payload and the retry would 413 again. Strip
        // oversized images first.
        if self.try_recover_after_payload_too_large(error) {
            return true;
        }
        if self.try_recover_after_image_rejection(error) {
            return true;
        }
        if !Self::is_context_limit_error(error) {
            return false;
        }
        if !self.provider.supports_compaction() {
            return false;
        }

        let context_limit = self.provider.context_window() as u64;
        let compaction = self.registry.compaction();

        let (dropped, usage_pct, lossy) = match compaction.try_write() {
            Ok(mut manager) => {
                let usage_pct = {
                    let all_messages = self.session.provider_messages();
                    manager.update_observed_input_tokens(context_limit);
                    if manager.recovery_refusal_active(all_messages) {
                        logging::warn(
                            "Context-limit auto-recovery refused: this source, model and settings were already blocked; automatic repetition stays off until the transcript or route changes",
                        );
                        return false;
                    }
                    manager.context_usage_with(all_messages) * 100.0
                };
                self.spawn_memory_compaction_flush();
                let all_messages = self.session.provider_messages();
                let recovered = match manager.hard_compact_with(all_messages) {
                    Ok(dropped) => Some((dropped, true)),
                    Err(reason) => {
                        logging::warn(&format!(
                            "Context-limit auto-recovery: hard compact failed ({reason}); trying the deterministic fallback"
                        ));
                        match manager.recover_failed_summary_with(all_messages, &reason) {
                            crate::compaction::recovery::RecoveryOutcome::Applied(report) => {
                                Some((report.covered_messages, true))
                            }
                            blocked => {
                                logging::warn(&format!(
                                    "Context-limit auto-recovery blocked: {:?}",
                                    blocked.blocked().map(|blocked| blocked.reason)
                                ));
                                None
                            }
                        }
                    }
                };
                let outcome = match recovered {
                    Some(outcome) => outcome,
                    None => {
                        self.sync_session_compaction_state_from_manager(&mut manager);
                        return false;
                    }
                };
                self.sync_session_compaction_state_from_manager(&mut manager);
                (outcome.0, usage_pct, outcome.1)
            }
            Err(_) => {
                logging::warn("Context-limit auto-recovery skipped: compaction manager lock busy");
                return false;
            }
        };

        self.cache_tracker.reset();
        self.kv_cache_monitor.reset();
        self.locked_tools = None;
        self.provider_session_id = None;
        self.session.provider_session_id = None;

        logging::warn(&format!(
            "Context limit exceeded; auto-compacted and retrying (dropped {} messages, usage was {:.1}%, lossy={lossy})",
            dropped, usage_pct
        ));
        crate::runtime_memory_log::emit_event(
            crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                "auto_compaction_applied",
                "context_limit_auto_compaction",
            )
            .with_session_id(self.session.id.clone())
            .with_detail(format!(
                "dropped_messages={dropped},usage_pct={usage_pct:.1},lossy={lossy}"
            ))
            .force_attribution(),
        );

        true
    }

    /// Best-effort recovery after a provider HTTP 413 "request too large" error.
    ///
    /// This failure is caused by the serialized request body (dominated by inline
    /// base64 images) exceeding the provider's size cap, which is independent of
    /// the token context window. We strip oversized images from the persisted
    /// transcript, oldest-first, down to a conservative byte budget and reset the
    /// provider session/cache so the caller can retry the same turn immediately.
    fn try_recover_after_payload_too_large(&mut self, error: &str) -> bool {
        if !crate::compaction::is_request_payload_too_large_error(error) {
            return false;
        }

        let stripped = self
            .session
            .strip_oversized_images(crate::compaction::PAYLOAD_IMAGE_CHAR_BUDGET);
        if stripped == 0 {
            logging::warn("Request-too-large recovery skipped: no oversized inline images to strip");
            return false;
        }
        self.reset_after_transcript_image_rewrite();

        logging::warn(&format!(
            "Request body exceeded provider size limit; stripped {} oversized inline image(s) and retrying",
            stripped
        ));
        crate::runtime_memory_log::emit_event(
            crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                "payload_too_large_recovered",
                "request_payload_too_large",
            )
            .with_session_id(self.session.id.clone())
            .with_detail(format!("images_stripped={stripped}"))
            .force_attribution(),
        );

        true
    }

    /// A provider rejected an inline image with a deterministic 400 (bad
    /// media type, undecodable data, a limit horon-agent does not model). Every
    /// retry would replay the same image, so replace stored images with text
    /// notes and retry once (#1712). The outbound clamp normally prevents
    /// this; this catches provider rules it does not know about.
    fn try_recover_after_image_rejection(&mut self, error: &str) -> bool {
        if !crate::compaction::is_image_rejection_error(error) {
            return false;
        }
        let stripped = self.session.strip_all_images();
        if stripped == 0 {
            return false;
        }
        self.reset_after_transcript_image_rewrite();
        if let Err(err) = self.save_session() {
            logging::warn(&format!(
                "Image-rejection recovery: failed to persist stripped transcript: {err}"
            ));
        }
        logging::warn(&format!(
            "Provider rejected an inline image; replaced {stripped} image(s) with text notes and retrying"
        ));
        crate::runtime_memory_log::emit_event(
            crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                "image_rejection_recovered",
                "provider_image_rejected",
            )
            .with_session_id(self.session.id.clone())
            .with_detail(format!("images_stripped={stripped}"))
            .force_attribution(),
        );
        true
    }

    /// The transcript's images changed; reseed compaction bookkeeping and
    /// reset provider session/cache state so the retry sends the new payload.
    fn reset_after_transcript_image_rewrite(&mut self) {
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            let state = self.session.compaction.clone();
            let provider_messages = self.session.messages_for_provider_ref();
            manager.reset();
            manager.set_budget(self.provider.context_window());
            if let Some(state) = state.as_ref() {
                manager.restore_persisted_state_with(state, provider_messages);
            } else {
                manager.seed_restored_messages_with(provider_messages);
            }
            self.session.set_compaction_generation(manager.generation());
            self.sync_session_compaction_state_from_manager(&mut manager);
        }

        self.cache_tracker.reset();
        self.kv_cache_monitor.reset();
        self.locked_tools = None;
        self.provider_session_id = None;
        self.session.provider_session_id = None;
    }

    fn try_recover_oversized_openai_native_compaction(&mut self) -> bool {
        let compaction = self.registry.compaction();
        let recovered = match compaction.try_write() {
            Ok(mut manager) => {
                if !manager.discard_oversized_openai_native_compaction() {
                    return false;
                }
                self.sync_session_compaction_state_from_manager(&mut manager);
                true
            }
            Err(_) => {
                logging::warn("OpenAI native compaction recovery skipped: compaction manager lock busy");
                false
            }
        };

        if !recovered {
            return false;
        }

        self.cache_tracker.reset();
        self.kv_cache_monitor.reset();
        self.locked_tools = None;
        self.provider_session_id = None;
        self.session.provider_session_id = None;

        logging::warn(
            "OpenAI native compaction payload exceeded provider size limit; discarded native state and retrying with text fallback",
        );
        crate::runtime_memory_log::emit_event(
            crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                "native_compaction_payload_recovered",
                "openai_encrypted_content_too_large",
            )
            .with_session_id(self.session.id.clone())
            .force_attribution(),
        );

        true
    }

    pub(super) fn effective_context_tokens_from_usage(
        &self,
        input_tokens: u64,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
    ) -> u64 {
        // Shared heuristic (horon-agent-compaction-core): keeps the compaction
        // manager's observed-token feed consistent with the client-side
        // context display.
        crate::compaction::effective_context_tokens_from_usage_with(
            self.provider.name(),
            self.provider.usage_is_inclusive(),
            input_tokens,
            cache_read_input_tokens,
            cache_creation_input_tokens,
        )
    }

    pub(super) fn update_compaction_usage_from_stream(
        &mut self,
        input_tokens: u64,
        cache_read_input_tokens: Option<u64>,
        cache_creation_input_tokens: Option<u64>,
    ) {
        // The prompt cache was written or refreshed by this response.
        self.last_provider_response_at = Some(std::time::Instant::now());
        if !self.provider.uses_horon_agent_compaction() {
            return;
        }
        let observed = self.effective_context_tokens_from_usage(
            input_tokens,
            cache_read_input_tokens,
            cache_creation_input_tokens,
        );
        if observed == 0 {
            return;
        }
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            manager.update_observed_input_tokens(observed);
            manager.push_token_snapshot(observed);
        };
    }

    /// Push an embedding snapshot for the semantic compaction mode.
    /// Called after each assistant turn with a short text snippet.
    /// No-op if the embedding model is unavailable or mode is not semantic.
    pub(super) fn push_embedding_snapshot_if_semantic(&mut self, text: &str) {
        use crate::config::CompactionMode;
        let is_semantic = {
            let compaction = self.registry.compaction();
            compaction
                .try_read()
                .map(|m| m.mode() == CompactionMode::Semantic)
                .unwrap_or(false)
        };
        if !is_semantic {
            return;
        }
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            manager.push_embedding_snapshot(text);
        };
    }

    /// The stream reports a snapshot length, which can include the current request.
    /// Leave it and any tool group spanning it in the active transcript. The store
    /// independently checks call IDs and ordering when committing the boundary.
    fn native_compaction_prefix(messages: &[StoredMessage], source_len: usize) -> usize {
        let limit = messages
            .iter()
            .rposition(StoredMessage::carries_user_intent)
            .unwrap_or(messages.len())
            .min(source_len);
        let mut pending = 0usize;
        let mut prefix = 0;
        for (index, message) in messages[..limit].iter().enumerate() {
            for block in &message.content {
                match block {
                    ContentBlock::ToolUse { .. } => pending += 1,
                    ContentBlock::ToolResult { .. } => pending = pending.saturating_sub(1),
                    _ => {}
                }
            }
            if pending == 0 {
                prefix = index + 1;
            }
        }
        prefix
    }

    /// Return the newly covered message count, or `None` if the window was skipped.
    ///
    /// The window is the canonical next context window: the compaction item
    /// plus every item the provider retained, in order. It is stored whole and
    /// bound to the route that produced it.
    ///
    /// A window that cannot be replayed is *not* applied. Recording a boundary
    /// over a payload the next request cannot send would hide the originals
    /// from the summarizer while replaying a substitute, so the transcript keeps
    /// its previous boundary and the originals stay available.
    pub(super) fn apply_openai_native_compaction_window(
        &mut self,
        window: Vec<serde_json::Value>,
        source_len: usize,
    ) -> Result<Option<usize>> {
        self.capture_compaction_route();
        let Some(encrypted_content) = window.iter().find_map(|item| {
            (item.get("type").and_then(|value| value.as_str()) == Some("compaction"))
                .then(|| item.get("encrypted_content").and_then(|value| value.as_str()))
                .flatten()
                .map(str::to_owned)
        }) else {
            logging::warn(
                "[OI] native compaction window has no compaction item; leaving the compacted boundary unchanged",
            );
            return Ok(None);
        };
        if !crate::provider::openai_request::openai_encrypted_content_is_sendable(&encrypted_content) {
            logging::warn(&format!(
                "Discarding oversized [OI] native compaction window before persist ({} chars); leaving the compacted boundary unchanged",
                encrypted_content.len(),
            ));
            crate::runtime_memory_log::emit_event(
                crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                    "native_compaction_window_rejected",
                    "openai_encrypted_content_too_large",
                )
                .with_session_id(self.session.id.clone())
                .force_attribution(),
            );
            return Ok(None);
        }
        if window
            .iter()
            .any(|item| !item.is_object() || item.get("type").and_then(|value| value.as_str()).is_none())
        {
            logging::warn(
                "[OI] native compaction window has an item that cannot be replayed; leaving the compacted boundary unchanged",
            );
            return Ok(None);
        }

        // Without this identity Session::prepare_compaction stores only inert
        // auxiliary data. Keep the previous window and client cache in that case.
        if self.session.provider_key.is_none()
            || self.session.model.is_none()
            || self.session.route_api_method.is_none()
        {
            return Ok(None);
        }
        let compacted_count = Self::native_compaction_prefix(self.session.active_context(), source_len);
        if compacted_count == 0 {
            return Ok(None);
        }

        let state = crate::session::StoredCompactionState {
            summary_text: String::new(),
            openai_encrypted_content: Some(encrypted_content),
            native_window: window,
            native_route: Some(crate::session::StoredNativeRoute {
                provider: self.provider.name().to_string(),
                model: self.provider.model(),
                route: self.session.route_api_method.clone(),
            }),
            covers_up_to_turn: compacted_count,
            original_turn_count: compacted_count,
            compacted_count: compacted_count + self.session.active_history_offset(),
            structured: None,
        };

        self.session.compaction = Some(state.clone());
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            manager.set_budget(self.provider.context_window());
            manager.observe_route_identity_with_route(
                self.provider.name(),
                &self.provider.model(),
                self.session.route_api_method.as_deref(),
            );
            manager.restore_persisted_stored_state_with(
                &self.session.compaction_for_active_context().unwrap_or(state.clone()),
                self.session.active_context(),
            );
        }

        self.cache_tracker.reset();
        self.kv_cache_monitor.reset();
        self.locked_tools = None;
        self.mcp_late_register_resolved = false;
        self.provider_session_id = None;
        self.session.provider_session_id = None;
        self.save_session()?;
        self.seed_compaction_from_session();
        crate::runtime_memory_log::emit_event(
            crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                "native_compaction_applied",
                "provider_native_compaction_persisted",
            )
            .with_session_id(self.session.id.clone())
            .force_attribution(),
        );
        Ok(Some(compacted_count))
    }
}

#[cfg(test)]
#[path = "compaction_job_tests.rs"]
mod compaction_job_tests;

#[cfg(test)]
#[path = "context_limit_tests.rs"]
mod context_limit_tests;

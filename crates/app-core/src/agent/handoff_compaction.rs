//! Handoff compaction: commit a generated handoff document as the boundary.
//!
//! The generator lives in [`crate::compaction::handoff`]; this module is the
//! commit hook. A successful document replaces the summary text of the stored
//! boundary and covers exactly the prefix the generator excluded from the
//! verbatim tail, so the next request is the document plus that tail. Nothing
//! is deleted: `history://current` still serves the whole transcript.
//!
//! A failed or cancelled generation commits nothing, and neither does a
//! document the generator refuses (empty, or without a `Goal` heading). The
//! transcript, the message count and the previous boundary all stay as they
//! were, which is why the outcome type names the failure instead of returning a
//! partial document.

use super::*;
use crate::compaction::handoff::{HandoffCompleter, HandoffDocument, HandoffError, generate_handoff};
use std::sync::atomic::AtomicBool;

/// What one requested handoff compaction did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffOutcome {
    /// The document became the boundary, covering `[0, covered)` of the active
    /// context.
    Committed { covered: usize },
    /// The recent-token budget kept every message verbatim; nothing was written.
    NothingToCover,
    /// The completion failed, or its document was refused (empty, or without a
    /// `Goal` heading). The transcript is unchanged.
    ProviderError(String),
    /// The caller cancelled before the completion answered. The transcript is
    /// unchanged.
    Cancelled,
}

impl Agent {
    /// Generate a handoff document and commit it as the compaction boundary.
    ///
    /// `recent_tokens` comes from `[compaction] recent_tokens`, scaled to the
    /// active model's context window and observed provider token ratio so small
    /// windows and high-token scripts still leave older turns to compact. The
    /// commit follows the same path as a model-requested rollover, with the
    /// generated document in place of the rollover marker.
    pub fn request_handoff_compaction(&mut self, cancel: &AtomicBool) -> HandoffOutcome {
        let recent_tokens = self.handoff_recent_tokens();
        self.request_handoff_compaction_with(cancel, recent_tokens, &crate::compaction::handoff::AuxCompletion)
    }

    /// Resolve the verbatim-tail budget for handoff compaction against the
    /// active model's context window and observed provider token ratio.
    fn handoff_recent_tokens(&self) -> usize {
        let summarized = self
            .session
            .compaction
            .as_ref()
            .map_or(0, |state| state.compacted_count)
            .saturating_sub(self.session.active_history_offset());
        let active: Vec<Message> = self
            .session
            .active_context()
            .iter()
            .skip(summarized)
            .map(crate::session::StoredMessage::to_message)
            .collect();
        let window = self.provider.context_window();
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            manager.set_budget(window);
            return manager.recent_token_allowance(&active);
        }
        let cfg = &crate::config::config().compaction;
        let capped = if cfg.max_context_tokens > 0 {
            window.min(cfg.max_context_tokens)
        } else {
            window
        };
        let settings = crate::compaction::ContextBudgetSettings {
            reserve_tokens: cfg.reserve_tokens,
            recent_tokens: cfg.recent_tokens,
            threshold_tokens: cfg.threshold_tokens,
            threshold_percent: cfg.threshold_percent.map(f64::from),
        };
        crate::compaction::compute_context_budget(capped, settings)
            .map(|budget| budget.recent_tokens)
            .unwrap_or(cfg.recent_tokens)
    }

    /// The same request with an explicit budget and completer, so a test needs
    /// neither the process config nor a network.
    fn request_handoff_compaction_with(
        &mut self,
        cancel: &AtomicBool,
        recent_tokens: usize,
        completer: &dyn HandoffCompleter,
    ) -> HandoffOutcome {
        // A summary that already covers part of the active context stays in front.
        let summarized = self
            .session
            .compaction
            .as_ref()
            .map_or(0, |state| state.compacted_count)
            .saturating_sub(self.session.active_history_offset());
        let messages: Vec<Message> = self
            .session
            .active_context()
            .iter()
            .skip(summarized)
            .map(crate::session::StoredMessage::to_message)
            .collect();
        // A second handoff replaces the first one's boundary, so the earlier
        // document travels into the prompt: the goal and constraints it recorded
        // are the ones the covered range no longer carries.
        let prior = self.session.compaction.as_ref().map(|state| state.summary_text.clone());
        let context_window = self.provider.context_window();
        let document = match run_off_thread(generate_handoff(
            &messages,
            recent_tokens,
            context_window,
            prior.as_deref(),
            completer,
            cancel,
        )) {
            Ok(document) => HandoffDocument {
                cutoff: summarized + document.cutoff,
                ..document
            },
            Err(HandoffError::NothingToCover) => return HandoffOutcome::NothingToCover,
            Err(HandoffError::Provider { detail }) => return HandoffOutcome::ProviderError(detail),
            Err(error @ (HandoffError::InvalidDocument { .. } | HandoffError::CoveredRangeTooLarge { .. })) => {
                return HandoffOutcome::ProviderError(error.to_string());
            }
            Err(HandoffError::Cancelled) => return HandoffOutcome::Cancelled,
        };
        HandoffOutcome::Committed {
            covered: self.commit_handoff_boundary(document),
        }
    }

    /// Commit `document` as the boundary and return how many messages it covers.
    ///
    /// The state is built in active-context coordinates, exactly like the
    /// rollover path: the manager restores it relative to the active context and
    /// the persistence step adds the history offset.
    fn commit_handoff_boundary(&mut self, document: HandoffDocument) -> usize {
        let offset = self.session.active_history_offset();
        let active_len = self.session.active_context().len();
        let covered = document.cutoff.min(active_len);
        let state = crate::session::StoredCompactionState {
            summary_text: document.document,
            covers_up_to_turn: offset + covered,
            original_turn_count: offset + active_len,
            compacted_count: covered,
            structured: Some(crate::session::StoredSummaryMetadata {
                // A document is prose, so the paths it covered travel beside
                // it exactly like a structured summary's manifest.
                restoration: (!document.restoration.entries.is_empty()).then(|| document.restoration.to_stored()),
                handoff: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        let compaction = self.registry.compaction();
        match compaction.try_write() {
            Ok(mut manager) => {
                manager.set_budget(self.provider.context_window());
                manager.restore_persisted_stored_state_with(&state, self.session.active_context());
                self.sync_session_compaction_state_from_manager(&mut manager);
                self.session.set_compaction_generation(manager.generation());
            }
            Err(_) => {
                // The manager lock is held by a turn that is still projecting.
                // The boundary is the session's state, so it is written there
                // and the next projection restores the manager from it.
                let mut stored = state;
                stored.compacted_count += offset;
                self.session.compaction = Some(stored);
                if let Err(error) = self.save_session() {
                    logging::error(&format!(
                        "Failed to persist the handoff boundary for session {}: {}",
                        self.session.id, error
                    ));
                }
            }
        }
        self.note_compaction_applied();
        logging::info(&format!(
            "[compaction/handoff] session {} committed a handoff boundary at message {} of {}",
            self.session.id,
            offset + covered,
            offset + active_len,
        ));
        covered
    }
}

/// Run one generation to completion from a synchronous caller.
///
/// The generation is a network call, so it needs a runtime, and the caller is
/// synchronous: it may be a plain thread or a runtime worker. A scoped worker
/// thread with its own current-thread runtime serves both without nesting
/// runtimes, and a panic inside the worker becomes a provider error instead of
/// unwinding into the caller.
fn run_off_thread<F>(future: F) -> Result<HandoffDocument, HandoffError>
where
    F: Future<Output = Result<HandoffDocument, HandoffError>> + Send,
{
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| HandoffError::Provider {
                    detail: format!("handoff runtime could not start: {error}"),
                })?;
            runtime.block_on(future)
        });
        worker.join().unwrap_or_else(|_| {
            Err(HandoffError::Provider {
                detail: "the handoff worker panicked".to_string(),
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aux_completion::CompletionRequest;
    use crate::provider::{EventStream, Provider};
    use crate::tool::Registry;
    use async_trait::async_trait;

    struct SmallWindowProvider(usize);

    #[async_trait]
    impl Provider for SmallWindowProvider {
        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> Result<EventStream> {
            Ok(Box::pin(futures::stream::empty()))
        }

        fn name(&self) -> &str {
            "small-window"
        }

        fn model(&self) -> String {
            "small-window-model".to_string()
        }

        fn context_window(&self) -> usize {
            self.0
        }

        fn fork(&self) -> Arc<dyn Provider> {
            Arc::new(Self(self.0))
        }
    }

    struct FixedCompleter(&'static str);

    #[async_trait]
    impl HandoffCompleter for FixedCompleter {
        async fn complete(&self, _request: CompletionRequest) -> Result<String> {
            Ok(self.0.to_string())
        }
    }

    #[tokio::test]
    async fn handoff_compaction_scales_recent_tokens_to_small_context_window() {
        let _lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("tempdir");
        let prev = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::invalidate_config_cache();

        let provider: Arc<dyn Provider> = Arc::new(SmallWindowProvider(2048));
        let registry = Registry::new(Arc::clone(&provider)).await;
        let mut agent = Agent::new(provider, registry);
        let padding = "가나다라마바사아자차카타파하 ".repeat(35);
        for turn in 1..=4 {
            agent.session.add_message(
                Role::User,
                vec![ContentBlock::Text {
                    text: format!("한국어 질문 {turn}: 문맥 누적 테스트"),
                    cache_control: None,
                }],
            );
            agent.session.add_message(
                Role::Assistant,
                vec![ContentBlock::Text {
                    text: format!("한국어 응답 {turn}: {padding}"),
                    cache_control: None,
                }],
            );
        }

        let recent_tokens = agent.handoff_recent_tokens();
        assert!(
            recent_tokens > 0 && recent_tokens < 2048,
            "recent_tokens must clamp to 2048 window, got {recent_tokens}"
        );

        let cancel = AtomicBool::new(false);
        let completer = FixedCompleter("## Goal\n한국어 문맥 압축 확인\n## Done\n- 이전 턴 요약 완료");
        let outcome = agent.request_handoff_compaction_with(&cancel, recent_tokens, &completer);
        match outcome {
            HandoffOutcome::Committed { covered } => {
                assert!(covered > 0, "expected older turns to be covered, got 0");
            }
            other => panic!("expected Committed on 2048 window with 4 Korean turns, got {other:?}"),
        }

        match prev {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::invalidate_config_cache();
    }
}

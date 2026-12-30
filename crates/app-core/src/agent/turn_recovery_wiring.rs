//! Bounded automatic continuation after a turn stops in a way the harness did
//! not expect.
//!
//! The classifier in `horon_agent_agent_runtime::turn_recovery` is pure over the
//! provider stop reason and the final assistant text. This module owns the part
//! that cannot be pure: deciding whether the stop is a real provider stop at
//! all, spending a bounded continuation budget, and writing the synthetic nudge
//! into the transcript. Both turn loops call it from the same place, so the two
//! mechanisms cannot drift.

use horon_agent_agent_runtime::turn_recovery::{MAX_AUTO_CONTINUATIONS, RecoveryClass, RecoveryMode, classify};
use horon_agent_provider_core::judge::{JudgeItem, JudgeQuestion, JudgeRequest};

use super::*;

/// Stable opening of the nudge this module appends. Tests and operators grep for
/// it, and the loops never produce it any other way.
pub(crate) const TURN_RECOVERY_NUDGE_PREFIX: &str = "[System reminder: your previous response ended unexpectedly";

/// Stable opening of the terminal notice written once the continuation budget
/// is spent.
pub(crate) const TURN_RECOVERY_EXHAUSTED_PREFIX: &str = "Automatic turn recovery was exhausted";

/// How much probability a judgment needs before the semantic class is acted on.
///
/// `0.5` is where the judge's own prompt says it does not know, so a tie is not
/// a reason to continue: the turn keeps the mode's own decision, exactly as a
/// failed judgment does. Every value at or above it, from an uncalibrated
/// model, is compared once and never reweighted; the threshold is a policy
/// choice, not a claim about the model's calibration.
const JUDGED_STOP_ACT_THRESHOLD: f32 = 0.5;

/// What the caller should do after the automatic-continuation check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AutoContinuation {
    /// One nudge is in the transcript; re-issue the request.
    Continued,
    /// The budget is spent. The notice is already in the transcript, and the
    /// caller ends the turn with it.
    Exhausted(String),
}

/// Provider stop tokens that mean the response genuinely ended.
///
/// Matching is by whole token, never by substring: the classifier's own
/// substring matching would otherwise read an error string such as
/// `"upstream error: budget exceeded"` as a truncation and continue a turn that
/// actually failed.
const CLEAN_STOP_TOKENS: &[&str] = &["stop", "end_turn", "end", "stop_sequence", "completed", "eos"];

/// Provider stop tokens that report the response was cut off by a length or
/// token budget.
const TRUNCATED_STOP_TOKENS: &[&str] = &["length", "max_tokens", "max_output_tokens", "truncated", "incomplete"];

/// Suppress an exact leading replay of the visible prefix on a drop recovery.
/// The model was asked for a continuation, but can restart from the beginning.
/// Buffer only while the bytes could be that whole prefix; release the buffer
/// on divergence or a non-text boundary so genuine continuations are not cut.
pub(super) fn skip_replayed_prefix<S, E>(
    stream: S,
    prefix: Option<String>,
) -> impl futures::Stream<Item = std::result::Result<StreamEvent, E>> + Unpin
where
    S: futures::Stream<Item = std::result::Result<StreamEvent, E>> + Unpin,
{
    use futures::StreamExt as _;

    use futures::future::Either;

    let Some(prefix) = prefix.filter(|text| !text.is_empty()) else {
        return Either::Left(stream);
    };
    Either::Right(Box::pin(futures::stream::unfold(
        (stream.fuse(), Some(prefix), String::new(), None),
        |(mut stream, mut prefix, mut buffered, mut pending)| async move {
            loop {
                let event = match pending.take() {
                    Some(event) => Some(event),
                    None => stream.next().await,
                };
                let Some(expected) = prefix.as_ref() else {
                    return event.map(|event| (event, (stream, prefix, buffered, pending)));
                };
                match event {
                    Some(Ok(StreamEvent::TextDelta(text))) => {
                        buffered.push_str(&text);
                        if let Some(suffix) = buffered.strip_prefix(expected.as_str()) {
                            let suffix = suffix.to_owned();
                            buffered.clear();
                            prefix = None;
                            if suffix.is_empty() {
                                continue;
                            }
                            return Some((Ok(StreamEvent::TextDelta(suffix)), (stream, prefix, buffered, pending)));
                        }
                        if expected.starts_with(buffered.as_str()) {
                            continue;
                        }
                        prefix = None;
                        let text = std::mem::take(&mut buffered);
                        return Some((Ok(StreamEvent::TextDelta(text)), (stream, prefix, buffered, pending)));
                    }
                    // Some providers report usage between text deltas. It does
                    // not mark a text boundary and must not cancel the comparison.
                    Some(Ok(event @ StreamEvent::TokenUsage { .. })) => {
                        return Some((Ok(event), (stream, prefix, buffered, pending)));
                    }
                    other if !buffered.is_empty() => {
                        let text = std::mem::take(&mut buffered);
                        return Some((Ok(StreamEvent::TextDelta(text)), (stream, None, buffered, other)));
                    }
                    other => return other.map(|event| (event, (stream, prefix, buffered, pending))),
                }
            }
        },
    )))
}

impl Agent {
    /// The configured recovery mode, mapped onto the runtime classifier's mode.
    pub(super) fn configured_recovery_mode() -> RecoveryMode {
        match crate::config::config().features.turn_recovery {
            crate::config::TurnRecoveryMode::Off => RecoveryMode::Off,
            crate::config::TurnRecoveryMode::Conservative => RecoveryMode::Conservative,
            crate::config::TurnRecoveryMode::Aggressive => RecoveryMode::Aggressive,
        }
    }

    /// The normalized stop token when the provider reported a stop this module
    /// understands, and `None` for anything else (a missing reason, a refusal, a
    /// paused server-tool turn, a stranded `tool_use`, or an error message that
    /// merely mentions a token name).
    ///
    /// This is the mandatory gate: the classifier is only ever handed a string
    /// that this function recognized as an actual provider stop variant.
    fn recovery_stop_token(stop_reason: Option<&str>) -> Option<String> {
        let token = stop_reason?.trim().to_ascii_lowercase();
        if token.is_empty() || token.split_whitespace().count() != 1 {
            return None;
        }
        // Refusals are deliberate and paused turns resume without a synthetic
        // message, so neither may take the nudge path.
        if Self::is_guardrail_stop_reason(Some(&token)) || Self::is_pause_turn_stop_reason(&token) {
            return None;
        }
        let known = CLEAN_STOP_TOKENS.contains(&token.as_str()) || TRUNCATED_STOP_TOKENS.contains(&token.as_str());
        known.then_some(token)
    }

    /// The detected reason in one clause, for the nudge and the notice.
    fn recovery_reason_label(class: RecoveryClass) -> &'static str {
        match class {
            RecoveryClass::BudgetTruncated => "the provider's output budget truncated the response",
            RecoveryClass::UnclosedStructure => "the final message leaves a code fence or list item open",
            RecoveryClass::SemanticPrematureStop => "the final sentence announces work that never started",
            RecoveryClass::CleanStop => "the response ended cleanly",
        }
    }

    /// Classify a finished, tool-call-free stop and, when the configured mode
    /// acts on it, append one synthetic continue-nudge and ask the caller to
    /// re-issue the request.
    ///
    /// Returns `None` when nothing should happen, so the caller keeps its
    /// existing recovery chain untouched: a clean stop, an unrecognized stop
    /// reason, a refusal, an abort, or a mode that does not act on this class.
    ///
    /// The semantic class is the one place the classifier only guesses: it reads
    /// the last sentence and matches an announcement pattern. When `[autojudge]`
    /// is enabled this asks the `judge` role for a typed second opinion on that
    /// class alone, and acts on the answer; every other class is deterministic
    /// and never judged. A judgment that is unavailable, fails, times out or
    /// answers with an unusable probability leaves the deterministic decision in
    /// place, so a broken judge can only cost a request, never change a turn.
    ///
    /// Because the switch itself is off by default, enabling it is what extends
    /// `conservative` to the semantic class; that reach is stated in
    /// `packages/docs-site/reference/runtime/turns.mdx` rather than implied. A judgment still runs on the
    /// stop that spends the last continuation, because its answer decides
    /// whether the terminal notice claims output may be missing.
    ///
    /// Callers must already have established that the turn actually finished
    /// (not aborted) and carried no tool calls. The spent budget lives in
    /// [`TurnState`](horon_agent_agent_runtime::TurnState), so a loop never
    /// keeps a counter of its own.
    pub(super) async fn maybe_auto_continue_unexpected_stop(
        &mut self,
        stop_reason: Option<&str>,
        final_text: &str,
    ) -> Result<Option<AutoContinuation>> {
        if self.is_graceful_shutdown() {
            return Ok(None);
        }
        let mode = Self::configured_recovery_mode();
        if mode == RecoveryMode::Off {
            return Ok(None);
        }
        let Some(token) = Self::recovery_stop_token(stop_reason) else {
            return Ok(None);
        };
        let class = classify(&token, final_text);
        if class.is_clean() {
            return Ok(None);
        }
        let mut acts = mode.acts_on(class);
        // A judgment is spent only where its answer can still change the turn:
        // it can grant a continuation, or, once the budget is gone, it can still
        // decide whether the terminal notice is recorded. A mode that neither
        // acts on this class nor is widened by the judge is not asked at all.
        // The bound is one judgment per unexpected stop, and the turn ends
        // immediately after the notice, so a run spends at most
        // `MAX_AUTO_CONTINUATIONS + 1`.
        if class == RecoveryClass::SemanticPrematureStop
            && (acts || Self::autojudge_widens_into(mode))
            && let Some(judged) = self.judged_semantic_stop(final_text).await
        {
            acts = judged;
        }
        if !acts {
            return Ok(None);
        }
        let budget_left = self.turn_state.auto_continuations() < MAX_AUTO_CONTINUATIONS;

        let label = Self::recovery_reason_label(class);

        if !budget_left {
            let attempts = self.turn_state.auto_continuations();
            let notice = format!(
                "{TURN_RECOVERY_EXHAUSTED_PREFIX} after {MAX_AUTO_CONTINUATIONS} automatic continuations (last detected: {label}). The turn ended with possibly incomplete output."
            );
            logging::warn(&format!(
                "Turn recovery exhausted after {} continuations (class={:?}, stop_reason={}); ending turn",
                attempts, class, token
            ));
            self.record_turn_recovery_notice(&notice);
            self.save_session()?;
            return Ok(Some(AutoContinuation::Exhausted(notice)));
        }

        let attempts = self.turn_state.record_auto_continuation();
        logging::warn(&format!(
            "Unexpected stop classified as {:?} (stop_reason={}); requesting automatic continuation {}/{}",
            class, token, attempts, MAX_AUTO_CONTINUATIONS
        ));
        self.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: format!(
                    "{TURN_RECOVERY_NUDGE_PREFIX} (detected: {label}; stop_reason: {token}). Continue exactly where you left off, do not repeat completed content, and if the next step is a tool call, emit the tool call now.]"
                ),
                cache_control: None,
            }],
        );
        self.save_session()?;
        Ok(Some(AutoContinuation::Continued))
    }

    /// End a printed run's turn with a notice after the text it got.
    pub(super) fn end_with_notice(
        &mut self,
        notice: &str,
        text: &str,
        stop_reason: Option<&str>,
        print_output: bool,
    ) -> Result<()> {
        if print_output {
            println!("\n{notice}");
        }
        self.turn_state
            .set_final_text(format!("{text}\n\n{notice}").trim_start());
        Ok(self.turn_state.finish(outcome_for_stop_reason(stop_reason))?)
    }

    /// Store the terminal notice the exhausted budget leaves behind.
    ///
    /// The notice is an assistant-role text message displayed as a system
    /// notice, so the model reads it on the next turn and the user reads it in
    /// the transcript.
    pub(super) fn record_turn_recovery_notice(&mut self, notice: &str) {
        self.add_message_with_display_role(
            Role::Assistant,
            vec![ContentBlock::Text {
                text: notice.to_string(),
                cache_control: None,
            }],
            Some(crate::session::StoredDisplayRole::System),
        );
    }

    /// Recover from a mid-stream connection/SSE drop before completion
    /// (`finish_reason` / `[DONE]`) when automatic turn recovery is enabled and
    /// no tool calls were queued in this stream.
    ///
    /// Shares [`TurnState::auto_continuations`] with
    /// [`Self::maybe_auto_continue_unexpected_stop`] so truncated stream retries
    /// stay bounded by [`MAX_AUTO_CONTINUATIONS`].
    pub(super) async fn maybe_recover_truncated_stream(
        &mut self,
        error_message: &str,
        partial_text: &str,
        had_tool_calls: bool,
    ) -> Result<bool> {
        if had_tool_calls || self.is_graceful_shutdown() {
            return Ok(false);
        }
        if Self::configured_recovery_mode() == RecoveryMode::Off {
            return Ok(false);
        }
        if !Self::is_truncated_stream_error(error_message) {
            return Ok(false);
        }
        if self.turn_state.auto_continuations() >= MAX_AUTO_CONTINUATIONS {
            return Ok(false);
        }

        let attempts = self.turn_state.record_auto_continuation();
        logging::warn(&format!(
            "Mid-stream drop before response completion ({error_message}); requesting automatic recovery {attempts}/{MAX_AUTO_CONTINUATIONS}"
        ));

        if !partial_text.trim().is_empty() {
            self.add_message(
                Role::Assistant,
                vec![ContentBlock::Text {
                    text: partial_text.to_string(),
                    cache_control: None,
                }],
            );
            self.add_message(
                Role::User,
                vec![ContentBlock::Text {
                    text: format!(
                        "{TURN_RECOVERY_NUDGE_PREFIX} (detected: the provider stream dropped before finishing; attempt {attempts}/{MAX_AUTO_CONTINUATIONS}). Continue exactly where you left off, do not repeat completed content, and if the next step is a tool call, emit the tool call now.]"
                    ),
                    cache_control: None,
                }],
            );
            self.save_session()?;
        }
        Ok(true)
    }

    pub(super) async fn try_recover_truncated_prefix(
        &mut self,
        error_message: &str,
        partial_text: &str,
        had_tool_calls: bool,
        recovered_partial_prefix: &mut String,
    ) -> Result<bool> {
        if self
            .maybe_recover_truncated_stream(error_message, partial_text, had_tool_calls)
            .await?
        {
            if !partial_text.trim().is_empty() {
                recovered_partial_prefix.push_str(partial_text);
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn emit_provider_guardrail_if_empty(
        &mut self,
        stop_reason: Option<&str>,
        text_empty: bool,
        has_reasoning: bool,
        reasoning_chars: usize,
        event_tx: &mpsc::UnboundedSender<ServerEvent>,
    ) {
        if let Some(notice) = Self::provider_guardrail_notice(stop_reason, text_empty, has_reasoning) {
            self.set_last_guardrail_notice(Some(notice.clone()));
            logging::warn(&format!(
                "{}: turn ended with no visible output (stop_reason={:?}, reasoning_chars={})",
                Self::empty_turn_log_event(stop_reason),
                stop_reason,
                reasoning_chars
            ));
            if let Err(error) = event_tx.send(ServerEvent::ProviderGuardrail {
                stop_reason: stop_reason.map(str::to_string),
                message: notice,
            }) {
                logging::debug(&format!("Failed to send ProviderGuardrail event: {error}"));
            }
        }
    }

    fn is_truncated_stream_error(message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        lower.contains("stream ended before the response finished")
            || lower.contains("ended before response.completed")
            || lower.contains("closed before response.completed")
            || lower.contains("stream closed before completion")
            || lower.contains("unexpected eof")
            || lower.contains("unexpected-eof")
            || lower.contains("unexpected end of file")
            || lower.contains("early eof")
            || lower.contains("incomplete stream")
            || lower.contains("incomplete message")
            || lower.contains("error reading a body from connection")
            || lower.contains("connection closed before message completed")
            || lower.contains("close_notify")
    }

    /// Whether enabling the judge extends `mode` to the semantic class.
    ///
    /// `aggressive` already acts on every non-clean class, so a judgment there
    /// only confirms or withdraws that decision. `conservative` deliberately
    /// leaves the semantic guess alone; turning the judge on is the one thing
    /// that changes that, and only because the answer comes from a model rather
    /// than a sentence pattern.
    fn autojudge_widens_into(mode: RecoveryMode) -> bool {
        mode == RecoveryMode::Conservative
    }

    /// Ask the `judge` role whether a semantic stop was premature.
    ///
    /// `Some(true)` means the judge is confident enough to act on the class,
    /// `Some(false)` means it is not, and `None` means no judgment was obtained
    /// and the caller keeps its deterministic decision. Every path that returns
    /// `None` is a fail-open path: the setting is off, no judge model resolves,
    /// the request cannot be built, or the attempt failed.
    ///
    /// This never retries. A judgment gates a turn that is already waiting, so a
    /// second attempt spends the user's time on the same coin flip.
    async fn judged_semantic_stop(&mut self, final_text: &str) -> Option<bool> {
        let config = crate::config::config();
        let enabled = self.autojudge_enabled().unwrap_or(config.autojudge.enabled);
        if !enabled {
            return None;
        }
        let target = match horon_agent_base::judge::judge_target_for_session(&self.session, &config.autojudge) {
            Ok(target) => target,
            Err(error) => {
                crate::logging::event_rate_limited(
                    crate::logging::LogLevel::Info,
                    "turn_recovery_judge_unavailable",
                    std::time::Duration::from_secs(300),
                    "TURN_RECOVERY_JUDGE_UNAVAILABLE",
                    vec![("reason", error.to_string())],
                );
                return None;
            }
        };
        let last_user = self.last_user_text();
        let state = horon_agent_base::judge::turn_recovery_state(&last_user, final_text);
        let request = JudgeRequest::new(
            state,
            vec![JudgeItem::new(
                "premature_stop",
                JudgeQuestion::boolean(
                    "The assistant announced work and then ended its turn with no tool call. \
                     Did it stop before finishing the work the user asked for?",
                ),
            )],
        )
        .inspect_err(|error| {
            crate::logging::event_rate_limited(
                crate::logging::LogLevel::Warn,
                "turn_recovery_judge_failed",
                std::time::Duration::from_secs(60),
                "TURN_RECOVERY_JUDGE_FAILED",
                vec![("reason", error.to_string())],
            );
        });
        let Ok(request) = request else {
            return None;
        };

        match horon_agent_base::judge::judge_with(
            &self.provider,
            &target.model,
            config.autojudge.attempt_timeout_ms(),
            &request,
        )
        .await
        {
            Ok(outcome) => {
                let probability = outcome.answers.probability("premature_stop");
                crate::logging::event_info(
                    "TURN_RECOVERY_JUDGE_ANSWER",
                    vec![
                        ("model", outcome.model),
                        (
                            "probability",
                            probability.map_or_else(String::new, |p| format!("{p:.3}")),
                        ),
                        ("elapsed_ms", outcome.elapsed.as_millis().to_string()),
                        (
                            "output_tokens",
                            outcome
                                .usage
                                .output_tokens
                                .map_or_else(String::new, |tokens| tokens.to_string()),
                        ),
                    ],
                );
                probability.map(|probability| probability >= JUDGED_STOP_ACT_THRESHOLD)
            }
            Err(error) => {
                crate::logging::event_rate_limited(
                    crate::logging::LogLevel::Warn,
                    "turn_recovery_judge_failed",
                    std::time::Duration::from_secs(60),
                    "TURN_RECOVERY_JUDGE_FAILED",
                    vec![("reason", error.to_string()), ("model", target.model)],
                );
                None
            }
        }
    }

    /// Tell the clients that older messages made room after a context refusal,
    /// and the window the refusal taught the provider when it is another one.
    pub(super) fn announce_context_recovery(
        &self,
        window_before: usize,
        events: &tokio::sync::mpsc::UnboundedSender<ServerEvent>,
    ) {
        drop(events.send(ServerEvent::Compaction {
            trigger: "auto_recovery".to_string(),
            pre_tokens: None,
            post_tokens: None,
            tokens_saved: None,
            duration_ms: None,
            messages_dropped: None,
            messages_compacted: None,
            summary_chars: None,
            active_messages: None,
        }));
        let window = self.provider.context_window();
        if window != window_before {
            drop(events.send(ServerEvent::ModelChanged {
                id: 0,
                model: self.provider_model(),
                provider_name: Some(self.provider.display_name()),
                context_window: Some(window as u64),
                error: None,
                resolved_credential: self.provider.active_resolved_credential(),
                reasoning_effort: self.provider.reasoning_effort(),
            }));
        }
    }

    /// The most recent user text in the active context, excluding the synthetic
    /// recovery nudges this module appends.
    fn last_user_text(&self) -> String {
        self.session
            .active_context()
            .iter()
            .rev()
            .filter(|message| message.role == Role::User)
            .map(|message| {
                message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .find(|text| {
                !text.trim().is_empty()
                    && !text.starts_with(TURN_RECOVERY_NUDGE_PREFIX)
                    && !text.trim_start().starts_with("<system-reminder>")
            })
            .map_or_else(String::new, String::from)
    }
}

use super::*;
use futures::FutureExt;
use horon_agent_tool_types::Language;
use horon_agent_tool_types::i18n::{AgentTextKey, agent_text, format_incomplete_turn_stop};
use std::panic::AssertUnwindSafe;

/// Localized variant of [`incomplete_turn_stop`] for the session's active language.
pub(super) fn incomplete_turn_stop_for_lang(stop_reason: Option<&str>, lang: Language) -> Option<ServerEvent> {
    let reason = stop_reason?;
    if Agent::should_continue_after_stop_reason(reason) || Agent::is_stranded_tool_use_stop(Some(reason)) {
        Some(ServerEvent::TurnStopped {
            reason: crate::protocol::TurnStopReason::LimitReached,
            message: format_incomplete_turn_stop(lang, reason),
            provider_stop_reason: Some(reason.to_string()),
        })
    } else {
        None
    }
}

impl Agent {
    pub(in crate::agent) async fn run_turn_streaming_mpsc(
        &mut self,
        event_tx: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<()> {
        // Loop detection is per turn, and a reminder this turn's guard set must
        // not reach the next turn.
        self.loop_guard.reset();
        self.begin_turn_state();
        // Register this turn's cancel signal for the whole turn, including the
        // outcome bookkeeping below: the guard resets the signal when it drops,
        // so a scope that ended before the outcome was named would report every
        // cancelled turn as a plain stop.
        let _turn_cancel_guard =
            crate::turn_cancel_registry::register_active_turn(&self.session.id, self.graceful_shutdown.clone());
        let mut in_flight = Some(InFlightGuard::new(
            self.session.id.clone(),
            self.soft_interrupt_queue.clone(),
        ));
        let deadline = self
            .swarm_budget
            .as_deref_mut()
            .and_then(super::swarm_budget::ChildBudget::deadline);
        let post_turn_events = event_tx.clone();
        let (outcome, expired_events) = if let Some(deadline) = deadline {
            let cancel = self.graceful_shutdown.clone();
            let turn = AssertUnwindSafe(self.run_turn_streaming_mpsc_inner(event_tx.clone(), in_flight.as_mut()))
                .catch_unwind();
            let (outcome, timed_out) = super::swarm_budget::run_until_deadline(turn, deadline, cancel).await;
            (outcome, timed_out.then_some(event_tx))
        } else {
            let outcome = AssertUnwindSafe(self.run_turn_streaming_mpsc_inner(event_tx, in_flight.as_mut()))
                .catch_unwind()
                .await;
            (outcome, None)
        };
        self.current_turn_system_reminder = None;
        match outcome {
            Ok(result) => {
                let result = if let Some(events) = expired_events {
                    let lang = crate::i18n::effective_language_for_session(&self.session.id);
                    Err(self.stop_child_at_limit(&events, agent_text(lang, AgentTextKey::TurnStoppedSwarmRuntimeLimit)))
                } else {
                    result
                };
                let rewound = self
                    .settle_soft_interrupt_turn(&mut in_flight, result.is_ok() && !self.is_graceful_shutdown())
                    .await;
                if rewound && post_turn_events.send(self.live_history_snapshot_event()).is_err() {
                    logging::debug("Live history snapshot dropped: client stream closed");
                }
                self.settle_streaming_turn_outcome(result.is_err());
                result
            }
            Err(payload) => {
                // A panic never reaches the normal settle point. Roll the
                // injected messages back here, then let the unwind continue
                // so the caller still observes the panic it caused.
                self.settle_soft_interrupt_turn(&mut in_flight, false).await;
                std::panic::resume_unwind(payload);
            }
        }
    }

    /// Record the streaming turn's exit reason when its loop left one open.
    fn settle_streaming_turn_outcome(&mut self, failed: bool) {
        if self.turn_state().outcome().is_some() {
            return;
        }
        let outcome = if failed {
            TurnOutcome::Error
        } else if self.is_graceful_shutdown() {
            TurnOutcome::Aborted
        } else {
            TurnOutcome::Stop
        };
        if let Err(error) = self.turn_state.finish(outcome) {
            logging::warn(&format!("Turn outcome not recorded: {error}"));
        }
    }

    /// Close announced tool calls skipped due to turn cancellation or server reload.
    ///
    /// Emits `ServerEvent::ToolDone` alongside the transcript `ToolResult` so live
    /// clients (`horon-tui`, ACP/Tern) never leave skipped sibling tool cards spinning.
    pub(super) fn write_shutdown_skipped_calls(
        &mut self,
        skipped_calls: &[ToolCall],
        event_tx: &mpsc::UnboundedSender<ServerEvent>,
    ) {
        let skipped = cut_off::skipped_call().to_string();
        let error = cut_off::error().to_string();
        for tc in skipped_calls {
            if event_tx
                .send(ServerEvent::ToolDone {
                    id: tc.id.clone(),
                    name: tc.name.clone(),
                    output: skipped.clone(),
                    error: Some(error.clone()),
                    verdict: Some(crate::tool::ToolVerdict::Interrupted),
                })
                .is_err()
            {
                logging::debug(&format!(
                    "Skipped tool {} ToolDone dropped: client stream closed",
                    tc.id
                ));
            }
            self.add_message(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: tc.id.clone(),
                    content: skipped.clone(),
                    is_error: Some(true),
                    verdict: Some(crate::tool::ToolVerdict::Interrupted),
                }],
            );
        }
    }

    /// Close tool calls that emitted `ToolStart` before the stream was cut off,
    /// without persisting a `ToolResult` (no `ToolUse` was committed for them).
    pub(super) fn close_unfinished_streaming_tools(
        streaming_tools: &mut HashMap<String, (ToolCall, String)>,
        event_tx: &mpsc::UnboundedSender<ServerEvent>,
    ) {
        if streaming_tools.is_empty() {
            return;
        }
        let mut unfinished: Vec<ToolCall> = streaming_tools.drain().map(|(_, (tc, _))| tc).collect();
        unfinished.sort_by(|a, b| a.id.cmp(&b.id));
        let skipped = cut_off::skipped_call().to_string();
        let error = cut_off::error().to_string();
        for tc in unfinished {
            let id = tc.id.clone();
            if event_tx
                .send(ServerEvent::ToolDone {
                    id: tc.id,
                    name: tc.name,
                    output: skipped.clone(),
                    error: Some(error.clone()),
                    verdict: Some(crate::tool::ToolVerdict::Interrupted),
                })
                .is_err()
            {
                logging::debug(&format!("Unfinished tool {id} ToolDone dropped: client stream closed"));
            }
        }
    }
}

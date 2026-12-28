//! Rewind with an optional branch summary.
//!
//! [`Agent::rewind_to_message`] discards everything after the stop point and
//! keeps no record of why. This module adds an opt-in report: when the request
//! asks for it and `[compaction] rewind_summary` is on, the abandoned branch is
//! summarised off-thread and the report is appended to the kept branch as one
//! hidden system reminder. The model reads it on the next turn, the transcript
//! view does not show it, and the summary is not itself a rewind target.
//!
//! Ordering matters. The discarded messages are captured and the rewind happens
//! before any network call, so a provider failure reports an error on top of a
//! rewind that still succeeded. [`RewindSummaryOutcome`] names which of those
//! happened; the failure detail also lands in `last_status_detail` so the
//! client-side history reply can show it.
//!
//! Undo needs no extra bookkeeping: [`Agent::undo_rewind`] restores the head
//! event recorded before the rewind, which orphans the appended summary event
//! along with every other message the rewind discarded.

use super::*;
use crate::compaction::rewind_summary::{
    RewindSummaryCompleter, RewindSummaryError, SidecarCompleter, generate_rewind_summary,
};
use std::sync::atomic::AtomicBool;
use std::sync::{LazyLock, Mutex as StdMutex, PoisonError};

/// Monotonic per-session rewind/clear generation so a late branch summary can
/// never apply after an ABA undo-then-rewind cycle lands on the same event head.
static REWIND_GENERATIONS: LazyLock<StdMutex<HashMap<String, u64>>> = LazyLock::new(StdMutex::default);

pub(super) fn bump_rewind_generation(session_id: &str) -> u64 {
    let mut map = REWIND_GENERATIONS.lock().unwrap_or_else(PoisonError::into_inner);
    let next = map.get(session_id).copied().unwrap_or(0).wrapping_add(1);
    map.insert(session_id.to_string(), next);
    next
}

pub(crate) fn current_rewind_generation(session_id: &str) -> u64 {
    REWIND_GENERATIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session_id)
        .copied()
        .unwrap_or(0)
}

/// What one requested rewind did about the branch summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RewindSummaryOutcome {
    /// The request did not ask for a summary; the rewind ran unchanged.
    NotRequested,
    /// The request asked for one but `[compaction] rewind_summary` is off.
    /// The rewind ran and nothing was appended.
    Disabled,
    /// The report was appended with this many bytes.
    Written { bytes: usize },
    /// The rewind discarded no messages, so there was nothing to report.
    NothingToSummarize,
    /// The rewind succeeded but the completion failed. Nothing was appended.
    ProviderError(String),
    /// The rewind succeeded but the completion was cancelled. Nothing was appended.
    Cancelled,
}

/// A completed rewind: how many messages it removed and what the summary did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RewindSummaryAttempt {
    /// Messages the rewind removed, as [`Agent::rewind_to_message`] reports it.
    pub removed: usize,
    /// What happened to the branch summary.
    pub outcome: RewindSummaryOutcome,
}

/// State handed from the synchronous rewind phase to an async summary task so
/// the server never holds the agent mutex across network I/O.
pub(crate) struct PendingRewindSummary {
    pub(crate) discarded: Vec<Message>,
    pub(crate) max_tokens: u32,
    pub(crate) rewound_head: Option<String>,
    pub(crate) expected_generation: u64,
    completer: SidecarCompleter,
}

impl PendingRewindSummary {
    /// Generate the branch summary asynchronously without holding the agent lock.
    pub(crate) async fn generate(&self, cancel: &AtomicBool) -> Result<String, RewindSummaryError> {
        generate_rewind_summary(&self.discarded, self.max_tokens, &self.completer, cancel).await
    }
}

/// Immediate result of [`Agent::prepare_rewind_with_summary`].
pub(crate) struct PreparedRewind {
    pub(crate) removed: usize,
    pub(crate) pending_summary: Option<PendingRewindSummary>,
}

/// Where the summary goes: opening tag, body, closing tag.
const SUMMARY_PREFIX: &str = "<system-reminder>\nThe branch that was just rewound away is summarised below. \
This is background for the work ahead, not a request.\n\n";
const SUMMARY_SUFFIX: &str = "\n</system-reminder>";

/// Where a model-written rewind report goes. Same reminder shape as the
/// auxiliary summary, so both share one storage path and one rendering rule.
const CHECKPOINT_REPORT_PREFIX: &str = "<system-reminder>\nThe model rewound to its own checkpoint. \
The work after it is replaced by the report below, which is background for the work ahead rather \
than a request.\n\n";

impl Agent {
    /// Rewind immediately and return any branch-summary work to run off the
    /// agent lock, so concurrent clients, heartbeats, and cancels never stall.
    pub(crate) fn prepare_rewind_with_summary(
        &mut self,
        message_index: usize,
        summarize: bool,
    ) -> Result<PreparedRewind> {
        let compaction = crate::config::config().compaction.clone();
        if !summarize || !compaction.rewind_summary {
            let removed = self.rewind_to_message(message_index).map_err(anyhow::Error::msg)?;
            return Ok(PreparedRewind {
                removed,
                pending_summary: None,
            });
        }
        let discarded = self.discarded_branch(message_index)?;
        let removed = self.rewind_to_message(message_index).map_err(anyhow::Error::msg)?;
        if discarded.is_empty() {
            return Ok(PreparedRewind {
                removed,
                pending_summary: None,
            });
        }
        let rewound_head = self.session.selected_event_head();
        let expected_generation = current_rewind_generation(&self.session.id);
        let sidecar = crate::sidecar::Sidecar::for_session_with_provider(&self.session, self.provider.fork());
        Ok(PreparedRewind {
            removed,
            pending_summary: Some(PendingRewindSummary {
                discarded,
                max_tokens: crate::compaction::rewind_summary::clamp_max_tokens(compaction.rewind_summary_tokens),
                rewound_head,
                expected_generation,
                completer: SidecarCompleter(sidecar),
            }),
        })
    }

    /// Apply the completed branch summary if the session is still at the head
    /// and rewind generation left by [`Self::prepare_rewind_with_summary`].
    pub(crate) fn finish_rewind_summary(
        &mut self,
        expected_head: Option<&str>,
        expected_generation: u64,
        generated: Result<String, RewindSummaryError>,
    ) -> RewindSummaryOutcome {
        if current_rewind_generation(&self.session.id) != expected_generation
            || self.session.selected_event_head().as_deref() != expected_head
        {
            return RewindSummaryOutcome::Cancelled;
        }
        let outcome = match generated {
            Ok(report) => self.append_rewind_summary(&report),
            Err(RewindSummaryError::NothingToSummarize) => RewindSummaryOutcome::NothingToSummarize,
            Err(RewindSummaryError::Cancelled) => RewindSummaryOutcome::Cancelled,
            Err(RewindSummaryError::Provider { detail }) => RewindSummaryOutcome::ProviderError(detail),
        };
        self.record_rewind_summary_outcome(&outcome);
        outcome
    }

    /// Build an unsolicited `ServerEvent::History` snapshot (`id = 0`) reflecting
    /// the current session transcript so live attached clients resync immediately.
    pub(crate) fn live_history_snapshot_event(&self) -> ServerEvent {
        let (rendered_messages, images) = crate::session::render_messages_and_images(&self.session);
        let active = self.session.active_context();
        let messages: Vec<crate::protocol::HistoryMessage> = rendered_messages
            .into_iter()
            .map(|msg| crate::server::foreground_state::history_message(msg, active, true))
            .collect();
        let totals = self.session.token_usage_totals();
        let total_tokens =
            (totals.messages_with_token_usage > 0).then_some((totals.input_tokens, totals.output_tokens));
        let token_usage_totals = (totals.messages_with_token_usage > 0).then_some(totals);
        ServerEvent::History(Box::new(crate::protocol::SessionHistory {
            id: 0,
            session_id: self.session.id.clone(),
            messages,
            images,
            provider_name: Some(self.provider_name()),
            provider_model: Some(self.provider_model()),
            subagent_model: self.session.subagent_model.clone(),
            agent_model_overrides: self.session.agent_model_overrides.clone(),
            autoreview_enabled: self.session.autoreview_enabled,
            autojudge_enabled: self.session.autojudge_enabled,
            available_models: Vec::new(),
            available_model_routes: Vec::new(),
            mcp_servers: Vec::new(),
            skills: Vec::new(),
            total_tokens,
            token_usage_totals,
            all_sessions: Vec::new(),
            client_count: None,
            server_version: None,
            server_name: None,
            server_icon: None,
            server_has_update: None,
            was_interrupted: None,
            reload_recovery: None,
            connection_type: self.last_connection_type.clone(),
            status_detail: self.last_status_detail.clone(),
            upstream_provider: self.last_upstream_provider.clone(),
            resolved_credential: self.active_resolved_credential(),
            reasoning_effort: self.provider.reasoning_effort(),
            service_tier: self.provider.service_tier(),
            compaction_mode: crate::config::config().compaction.mode.clone(),
            activity: None,
            acp_protocol_version: None,
        }))
    }

    /// Rewind to a 1-based visible message index, optionally summarising the
    /// branch the rewind discards.
    ///
    /// `summarize` false is exactly [`Agent::rewind_to_message`]: the session is
    /// byte-identical to a rewind that never heard of this setting.
    pub fn rewind_to_message_with_summary(&mut self, message_index: usize, summarize: bool) -> Result<usize> {
        let compaction = crate::config::config().compaction.clone();
        let outcome = self.rewind_to_message_and_summarise(
            message_index,
            summarize,
            compaction.rewind_summary,
            crate::compaction::rewind_summary::clamp_max_tokens(compaction.rewind_summary_tokens),
            &crate::compaction::rewind_summary::AuxCompletion,
        )?;
        self.record_rewind_summary_outcome(&outcome.outcome);
        Ok(outcome.removed)
    }

    /// The same rewind with the setting, the allowance and the completer passed
    /// in, so a test needs neither the process config nor a network.
    pub(crate) fn rewind_to_message_and_summarise(
        &mut self,
        message_index: usize,
        summarize: bool,
        enabled: bool,
        max_tokens: u32,
        completer: &dyn RewindSummaryCompleter,
    ) -> Result<RewindSummaryAttempt> {
        if !summarize {
            let removed = self.rewind_to_message(message_index).map_err(anyhow::Error::msg)?;
            return Ok(RewindSummaryAttempt {
                removed,
                outcome: RewindSummaryOutcome::NotRequested,
            });
        }
        if !enabled {
            let removed = self.rewind_to_message(message_index).map_err(anyhow::Error::msg)?;
            return Ok(RewindSummaryAttempt {
                removed,
                outcome: RewindSummaryOutcome::Disabled,
            });
        }

        let discarded = self.discarded_branch(message_index)?;
        // The rewind happens before the completion: a report is worth having only
        // for a branch that is actually gone, and a failed call must not leave the
        // conversation where it was.
        let removed = self.rewind_to_message(message_index).map_err(anyhow::Error::msg)?;
        if discarded.is_empty() {
            return Ok(RewindSummaryAttempt {
                removed,
                outcome: RewindSummaryOutcome::NothingToSummarize,
            });
        }

        let cancel = AtomicBool::new(false);
        let generated = run_off_thread(generate_rewind_summary(&discarded, max_tokens, completer, &cancel));
        let outcome = match generated {
            Ok(report) => self.append_rewind_summary(&report),
            Err(RewindSummaryError::NothingToSummarize) => RewindSummaryOutcome::NothingToSummarize,
            Err(RewindSummaryError::Cancelled) => RewindSummaryOutcome::Cancelled,
            Err(RewindSummaryError::Provider { detail }) => RewindSummaryOutcome::ProviderError(detail),
        };
        Ok(RewindSummaryAttempt { removed, outcome })
    }

    /// The messages a rewind to `message_index` would discard.
    ///
    /// The index is a visible transcript number, so it is resolved through the
    /// same `rewind_target_stored_indices` mapping the rewind itself uses; the
    /// discarded branch is every stored message after that one.
    fn discarded_branch(&self, message_index: usize) -> Result<Vec<Message>> {
        let snapshot = self.session.history_snapshot()?;
        let targets = snapshot.rewind_target_stored_indices();
        let Some(stored) = targets.get(message_index.saturating_sub(1)).copied() else {
            // The rewind itself reports the range error; an empty branch here
            // keeps this path from inventing a second message.
            return Ok(Vec::new());
        };
        let history = snapshot.history_messages()?;
        Ok(history.iter().skip(stored + 1).map(StoredMessage::to_message).collect())
    }

    /// Append `report` to the kept branch and return what was written.
    ///
    /// The message is a hidden system reminder: `StoredDisplayRole::System`
    /// keeps it out of the rendered transcript and out of rewind targets, and
    /// the `<system-reminder>` wrapper is what the provider projection needs to
    /// hand it to the model as background rather than as a user request.
    fn append_rewind_summary(&mut self, report: &str) -> RewindSummaryOutcome {
        self.append_reminder(SUMMARY_PREFIX, report)
    }

    /// The same record for a report the model wrote itself, which is how a
    /// model-requested rewind keeps one storage path with #71's summary.
    fn append_checkpoint_report(&mut self, report: &str) -> RewindSummaryOutcome {
        self.append_reminder(CHECKPOINT_REPORT_PREFIX, report)
    }

    fn append_reminder(&mut self, prefix: &str, report: &str) -> RewindSummaryOutcome {
        let body = report.trim();
        if body.is_empty() {
            return RewindSummaryOutcome::NothingToSummarize;
        }
        let text = format!("{prefix}{body}{SUMMARY_SUFFIX}");
        let bytes = text.len();
        self.add_message_with_display_role(
            Role::User,
            vec![ContentBlock::Text {
                text,
                cache_control: None,
            }],
            Some(StoredDisplayRole::System),
        );
        if let Err(error) = self.save_session() {
            logging::warn(&format!(
                "Could not persist the rewind summary for session {}: {error}",
                self.session.id
            ));
        }
        logging::info(&format!(
            "[rewind/summary] session {} appended a {bytes}-byte branch summary",
            self.session.id
        ));
        RewindSummaryOutcome::Written { bytes }
    }

    /// Report a summary failure where the client can see it.
    fn record_rewind_summary_outcome(&mut self, outcome: &RewindSummaryOutcome) {
        if let RewindSummaryOutcome::ProviderError(detail) = outcome {
            logging::warn(&format!(
                "[rewind/summary] session {} rewound, but the branch summary failed: {detail}",
                self.session.id
            ));
            // The history reply carries this as its status detail, so a caller
            // sees both the rewind and why the report is missing.
            self.last_status_detail = Some(format!("rewind summary failed: {detail}"));
        }
    }

    /// Rewind to a 1-based visible message index and keep `report` in place of
    /// the discarded branch.
    ///
    /// This is the rewind a model-requested `rewind` tool call performs: the
    /// same [`Agent::rewind_to_message`] path, so a client `RewindUndo` can
    /// restore the removed history, followed by the report as one hidden
    /// reminder.
    pub(crate) fn rewind_to_message_with_report(&mut self, message_index: usize, report: &str) -> Result<usize> {
        if report.trim().is_empty() {
            anyhow::bail!("a rewind report must not be empty");
        }
        let removed = self.rewind_to_message(message_index).map_err(anyhow::Error::msg)?;
        // The body is non-empty here, so the append always writes; a save
        // failure is logged by that path and must not fail a rewind that has
        // already succeeded.
        self.append_checkpoint_report(report);
        Ok(removed)
    }

    /// Apply a `checkpoint` or `rewind` request the model queued this turn.
    ///
    /// Called when a committed turn settles: the transcript is final, so the
    /// marker is the last record and the retained report cannot orphan a tool
    /// result. A failed or cancelled turn clears the request instead, because
    /// the work it described never happened.
    ///
    /// Returns `true` when a checkpoint rewind mutated the visible transcript
    /// so live streaming clients can be pushed a refreshed `History` snapshot.
    pub(super) fn apply_pending_checkpoint_rewind(&mut self) -> bool {
        let session_id = self.session.id.clone();
        let Some(request) = crate::tool::checkpoint::take_pending(&session_id) else {
            return false;
        };
        match request {
            crate::tool::checkpoint::Pending::Checkpoint => {
                self.commit_checkpoint_marker(&session_id);
                false
            }
            crate::tool::checkpoint::Pending::Rewind { report } => self.apply_checkpoint_rewind(&session_id, &report),
        }
    }

    /// Append the checkpoint record, unless one is already active.
    fn commit_checkpoint_marker(&mut self, session_id: &str) {
        let snapshot = match self.session.history_snapshot() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                logging::warn(&format!(
                    "Could not record a checkpoint for session {session_id}: {error}"
                ));
                return;
            }
        };
        let stored = match snapshot.history_messages() {
            Ok(stored) => stored,
            Err(error) => {
                logging::warn(&format!(
                    "Could not record a checkpoint for session {session_id}: {error}"
                ));
                return;
            }
        };
        if crate::tool::checkpoint::newest_marker_index(&stored).is_some() {
            logging::warn(&format!(
                "[checkpoint] session {session_id} already has an active checkpoint; not adding another"
            ));
            return;
        }
        let (role, content, display_role) = crate::tool::checkpoint::marker_message();
        self.add_message_with_display_role(role, content, display_role);
        if let Err(error) = self.save_session() {
            logging::warn(&format!(
                "Could not persist the checkpoint for session {session_id}: {error}"
            ));
            return;
        }
        logging::info(&format!("[checkpoint] session {session_id} recorded a checkpoint"));
    }

    /// Cut the transcript back to the newest active checkpoint and keep the
    /// model's report. Returns `true` when the rewind succeeded.
    fn apply_checkpoint_rewind(&mut self, session_id: &str, report: &str) -> bool {
        let snapshot = match self.session.history_snapshot() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                logging::warn(&format!("Could not rewind session {session_id}: {error}"));
                return false;
            }
        };
        let stored = match snapshot.history_messages() {
            Ok(stored) => stored,
            Err(error) => {
                logging::warn(&format!("Could not rewind session {session_id}: {error}"));
                return false;
            }
        };
        let Some(marker) = crate::tool::checkpoint::newest_marker_index(&stored) else {
            logging::warn(&format!(
                "[checkpoint] session {session_id} queued a rewind with no active checkpoint; dropping it"
            ));
            return false;
        };
        let target = crate::tool::checkpoint::messages_before(&snapshot, marker);
        if target == 0 {
            logging::warn(&format!(
                "[checkpoint] session {session_id} has nothing before its checkpoint to rewind to"
            ));
            return false;
        }
        match self.rewind_to_message_with_report(target, report) {
            Ok(removed) => {
                logging::info(&format!(
                    "[checkpoint] session {session_id} rewound to its checkpoint, removing {removed} message(s)"
                ));
                true
            }
            Err(error) => {
                logging::warn(&format!(
                    "Could not rewind session {session_id} to its checkpoint: {error}"
                ));
                false
            }
        }
    }
}

/// Run one generation to completion from a synchronous caller.
///
/// Mirrors the handoff runner: a scoped worker thread with its own
/// current-thread runtime, so a plain thread and a runtime worker can both call
/// it without nesting runtimes, and a panic in the worker becomes a provider
/// error instead of unwinding into the caller.
fn run_off_thread<F>(future: F) -> Result<String, RewindSummaryError>
where
    F: Future<Output = Result<String, RewindSummaryError>> + Send,
{
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| RewindSummaryError::Provider {
                    detail: format!("rewind summary runtime could not start: {error}"),
                })?;
            runtime.block_on(future)
        });
        worker.join().unwrap_or_else(|_| {
            Err(RewindSummaryError::Provider {
                detail: "the rewind summary worker panicked".to_string(),
            })
        })
    })
}

#[cfg(test)]
#[path = "rewind_summary_tests.rs"]
mod rewind_summary_tests;

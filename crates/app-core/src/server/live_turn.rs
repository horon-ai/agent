//! Server-initiated ("wake") turns for live sessions.
//!
//! Several server paths start a full conversation turn in a session without
//! that session's client sending a message: swarm DM/broadcast wake delivery,
//! background-task completion wakes, scheduled-task delivery, and post-reload
//! resume. Those turns must keep the same bookkeeping as client-initiated
//! turns, otherwise the swarm member status stays "ready/idle" while the agent
//! is actually streaming and attached TUIs never learn the turn finished.
//!
//! This module is the single shared implementation: it marks the member
//! `running` while the turn streams, flips it back to `ready` (with a
//! completion report) or `failed` at the end, and fans out a terminal
//! `Done`/`Error` event (id 0) so attached clients can settle the externally
//! started turn in their UI.

use super::client_lifecycle::process_locked_message_streaming_mpsc;
use super::{
    SwarmEvent, SwarmMember, session_event_fanout_sender, truncate_detail, update_member_status,
    update_member_status_with_report,
};
use crate::agent::Agent;
use crate::protocol::ServerEvent;
use futures::FutureExt;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock, broadcast};

type SessionAgents = Arc<RwLock<HashMap<String, Arc<Mutex<Agent>>>>>;

/// How long a wake waits for a finished turn to hand its idle state over.
///
/// The handover itself is bounded by `IDLE_FORWARD_BOUND` (5 s) in
/// [`super::foreground_state`]; this is only the wake's own safety bound.
const HANDOVER_WAIT: Duration = Duration::from_secs(10);

/// Swarm bookkeeping handles needed to keep member status accurate around a
/// server-initiated turn.
#[derive(Clone)]
pub(super) struct LiveTurnSwarmContext {
    pub members: Arc<RwLock<HashMap<String, SwarmMember>>>,
    pub swarms_by_id: Arc<RwLock<HashMap<String, HashSet<String>>>>,
    pub event_history: Arc<RwLock<VecDeque<SwarmEvent>>>,
    pub event_counter: Arc<AtomicU64>,
    pub event_tx: broadcast::Sender<SwarmEvent>,
}

impl LiveTurnSwarmContext {
    pub(super) fn new(
        members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
        swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
        event_history: &Arc<RwLock<VecDeque<SwarmEvent>>>,
        event_counter: &Arc<AtomicU64>,
        event_tx: &broadcast::Sender<SwarmEvent>,
    ) -> Self {
        Self {
            members: Arc::clone(members),
            swarms_by_id: Arc::clone(swarms_by_id),
            event_history: Arc::clone(event_history),
            event_counter: Arc::clone(event_counter),
            event_tx: event_tx.clone(),
        }
    }
}

/// Reserve the live agent for `session_id` when the session has at least one
/// live client attachment and its agent is currently idle.
///
/// The returned guard *is* the reservation: it stays held until the tracked
/// turn finishes, so two concurrent wakes cannot both observe the agent as
/// idle and then serialize behind each other (#1152).
///
/// A lock held by a turn that has *ended* is not a busy session: the turn owner
/// keeps it until the fanout forwarded the idle state to every attachment. A
/// wake that gives up there falls back to the soft interrupt queue, which only
/// a running turn drains, so the message would wait for an unrelated turn
/// (#263). When the lock is held by exactly that handover the wake waits for it
/// and takes the lock; a lock held by anything else still answers `None` at
/// once and the caller keeps its queue fallback.
pub(super) async fn idle_live_agent(
    session_id: &str,
    sessions: &SessionAgents,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
) -> Option<OwnedMutexGuard<Agent>> {
    let agent = {
        let guard = sessions.read().await;
        guard.get(session_id).cloned()
    }?;

    let has_live_attachments = {
        let members = swarm_members.read().await;
        members
            .get(session_id)
            .map(|member| !member.event_txs.is_empty() || !member.event_tx.is_closed())
            .unwrap_or(false)
    };
    if !has_live_attachments {
        return None;
    }

    match agent.clone().try_lock_owned() {
        Ok(guard) => Some(guard),
        Err(_) => {
            if !super::foreground_state::await_handover(session_id, HANDOVER_WAIT).await {
                return None;
            }
            // Taken on a clone, so the map still owns the agent if this fails.
            agent.try_lock_owned().ok()
        }
    }
}

/// Spawn `message` as a full tracked turn in a live session.
///
/// Mirrors the client-initiated turn lifecycle: the swarm member is marked
/// `running` before the turn starts and `ready` (with a completion report) or
/// `failed` when it finishes. A synthetic terminal `Done { id: 0 }` (or
/// `Error { id: 0, .. }`) is fanned out to attached clients so their UI can
/// finish rendering the externally started turn.
pub(super) async fn spawn_tracked_live_turn(
    session_id: &str,
    agent: OwnedMutexGuard<Agent>,
    message: String,
    system_reminder: Option<String>,
    display_role: Option<crate::session::StoredDisplayRole>,
    status_detail: Option<String>,
    swarm: LiveTurnSwarmContext,
) {
    spawn_tracked_live_turn_with_completion(
        session_id,
        agent,
        message,
        system_reminder,
        display_role,
        status_detail,
        swarm,
        None,
    )
    .await;
}

/// Same as [`spawn_tracked_live_turn`], and reports the turn outcome to
/// `completion` when the caller passed one.
///
/// The channel receives the turn's latest assistant text after a successful
/// turn (`None` when the turn produced no visible answer) and `None` after a
/// failed turn, once the member status is published and before the agent
/// reservation is released.
#[expect(
    clippy::too_many_arguments,
    reason = "live turn spawn carries the swarm context and an optional completion channel"
)]
pub(super) async fn spawn_tracked_live_turn_with_completion(
    session_id: &str,
    agent: OwnedMutexGuard<Agent>,
    message: String,
    system_reminder: Option<String>,
    display_role: Option<crate::session::StoredDisplayRole>,
    status_detail: Option<String>,
    swarm: LiveTurnSwarmContext,
    completion: Option<tokio::sync::oneshot::Sender<Option<String>>>,
) {
    update_member_status(
        session_id,
        "running",
        status_detail,
        &swarm.members,
        &swarm.swarms_by_id,
        Some(&swarm.event_history),
        Some(&swarm.event_counter),
        Some(&swarm.event_tx),
    )
    .await;

    let event_tx = session_event_fanout_sender(session_id.to_string(), Arc::clone(&swarm.members));
    let session_id = session_id.to_string();
    tokio::spawn(async move {
        // Closed after the terminal Done/Error below, so a v2 editor sees the
        // idle state as this turn's last event, also when the task is aborted.
        let mut foreground = super::foreground_state::ForegroundGuard::new(&event_tx);
        let mut agent = foreground.keep_until_forwarded(agent);
        let report = foreground.report(None);
        let start_message_index = agent.message_count();
        let pending_queue = agent.soft_interrupt_queue();
        let (result, stop_reason) = catch_live_turn_panic(async {
            if let Some(display_role) = display_role {
                agent
                    .run_once_streaming_mpsc_with_display_role(
                        &message,
                        vec![],
                        system_reminder,
                        event_tx.clone(),
                        Some(display_role),
                        Some(report),
                    )
                    .await
            } else {
                process_locked_message_streaming_mpsc(
                    &mut agent,
                    &message,
                    vec![],
                    system_reminder,
                    event_tx.clone(),
                    Some(report),
                )
                .await
            }
        })
        .await;
        foreground.finish(result.is_ok());
        let completion_report = result
            .is_ok()
            .then(|| agent.latest_assistant_text_after(start_message_index))
            .flatten();
        // Keep the reservation until after the terminal status is published.
        // Releasing it earlier lets a follow-up wake reserve the agent and
        // publish `running`, which this turn's later `ready`/`failed` would
        // then overwrite, hiding the newer turn and suppressing its
        // coordinator completion notification.
        let reservation = agent;
        let pending = pending_queue.lock().map(|queue| queue.len()).unwrap_or(0);
        if pending > 0 {
            let _ = event_tx.send(ServerEvent::SoftInterruptQueue { pending });
        }
        match result {
            Ok(()) => {
                update_member_status_with_report(
                    &session_id,
                    "ready",
                    None,
                    completion_report.clone(),
                    &swarm.members,
                    &swarm.swarms_by_id,
                    Some(&swarm.event_history),
                    Some(&swarm.event_counter),
                    Some(&swarm.event_tx),
                )
                .await;
                if let Some(tx) = completion {
                    drop(tx.send(completion_report));
                }
                let _ = event_tx.send(ServerEvent::Done { id: 0 });
            }
            Err(error) => {
                crate::logging::error(&format!(
                    "Server-initiated turn failed for live session {}: {}",
                    session_id, error
                ));
                update_member_status(
                    &session_id,
                    "failed",
                    Some(truncate_detail(&error.to_string(), 120)),
                    &swarm.members,
                    &swarm.swarms_by_id,
                    Some(&swarm.event_history),
                    Some(&swarm.event_counter),
                    Some(&swarm.event_tx),
                )
                .await;
                if let Some(tx) = completion {
                    drop(tx.send(None));
                }
                let _ = event_tx.send(ServerEvent::TurnStopped {
                    reason: stop_reason,
                    message: crate::util::format_error_chain(&error),
                    provider_stop_reason: None,
                });
                let _ = event_tx.send(ServerEvent::Error {
                    id: 0,
                    message: crate::util::format_error_chain(&error),
                    retry_after_secs: None,
                });
            }
        }
        // The next turn starts only once every attachment has this one's end.
        foreground.close(reservation).await;
        // Drain any `<irc>` soft interrupt that landed after this turn's final
        // step-boundary check so it never strands while the session sits idle.
        super::irc::schedule_stranded_irc_drain(&session_id, pending_queue);
    });
}

/// Run `message` immediately as a tracked turn if the session is live and
/// idle. Returns `true` when the turn was started.
pub(super) async fn run_live_turn_if_idle(
    session_id: &str,
    message: &str,
    system_reminder: Option<String>,
    sessions: &SessionAgents,
    swarm: LiveTurnSwarmContext,
) -> bool {
    let Some(agent) = idle_live_agent(session_id, sessions, &swarm.members).await else {
        return false;
    };
    let detail = Some(truncate_detail(message, 120)).filter(|detail| !detail.is_empty());
    spawn_tracked_live_turn(
        session_id,
        agent,
        message.to_string(),
        system_reminder,
        None,
        detail,
        swarm,
    )
    .await;
    true
}

/// Same as [`run_live_turn_if_idle`], and hands back the turn's completion
/// channel when the turn was started.
pub(super) async fn run_live_turn_if_idle_with_completion(
    session_id: &str,
    message: &str,
    system_reminder: Option<String>,
    sessions: &SessionAgents,
    swarm: LiveTurnSwarmContext,
) -> Option<tokio::sync::oneshot::Receiver<Option<String>>> {
    let agent = idle_live_agent(session_id, sessions, &swarm.members).await?;
    let detail = Some(truncate_detail(message, 120)).filter(|detail| !detail.is_empty());
    let (tx, rx) = tokio::sync::oneshot::channel();
    spawn_tracked_live_turn_with_completion(
        session_id,
        agent,
        message.to_string(),
        system_reminder,
        None,
        detail,
        swarm,
        Some(tx),
    )
    .await;
    Some(rx)
}

pub(super) async fn run_live_system_turn_if_idle(
    session_id: &str,
    message: &str,
    sessions: &SessionAgents,
    swarm: LiveTurnSwarmContext,
) -> bool {
    let Some(agent) = idle_live_agent(session_id, sessions, &swarm.members).await else {
        return false;
    };
    let detail = Some(truncate_detail(message, 120)).filter(|detail| !detail.is_empty());
    spawn_tracked_live_turn(
        session_id,
        agent,
        message.to_string(),
        None,
        Some(crate::session::StoredDisplayRole::System),
        detail,
        swarm,
    )
    .await;
    true
}

/// Catch only unwind panics. A killed process cannot emit a trustworthy event.
async fn catch_live_turn_panic<F>(turn: F) -> (anyhow::Result<()>, crate::protocol::TurnStopReason)
where
    F: std::future::Future<Output = anyhow::Result<()>>,
{
    use crate::protocol::TurnStopReason;
    match std::panic::AssertUnwindSafe(turn).catch_unwind().await {
        Ok(result) => (result, TurnStopReason::Failure),
        Err(payload) => {
            let message = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("unknown panic");
            (
                Err(anyhow::anyhow!("Processing task panicked: {}", message)),
                TurnStopReason::Crash,
            )
        }
    }
}

#[cfg(test)]
#[path = "live_turn_tests.rs"]
mod completion_tests;

#[cfg(test)]
mod stop_reason_tests {
    use super::catch_live_turn_panic;
    use crate::protocol::TurnStopReason;

    #[tokio::test]
    async fn abnormal_stop_classifies_panics_without_parsing_error_strings() {
        let (result, reason) = catch_live_turn_panic(async { panic!("provider exploded") }).await;
        assert_eq!(reason, TurnStopReason::Crash);
        assert!(result.unwrap_err().to_string().contains("provider exploded"));
        let (result, reason) =
            catch_live_turn_panic(async { Err(anyhow::anyhow!("Processing task panicked: just provider text")) }).await;
        assert_eq!(reason, TurnStopReason::Failure);
        assert!(result.is_err());
        assert!(catch_live_turn_panic(async { Ok(()) }).await.0.is_ok());
    }
}

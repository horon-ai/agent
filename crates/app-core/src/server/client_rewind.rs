use super::client_state::handle_get_history;
use super::foreground_state::HistoryIds;
use super::{ClientConnectionInfo, SessionAgents, SwarmMember, VersionedPlan, send_swarm_plan_to_session};
use crate::agent::{Agent, RewindSummaryOutcome};
use crate::protocol::ServerEvent;
use crate::provider::Provider;
use crate::transport::WriteHalf;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;
use tokio::sync::{Mutex, MutexGuard, RwLock, mpsc};

/// Bounded wait when acquiring `agent` for rewind/undo so a brief metadata read
/// passes while a peer turn starting up fails fast instead of stalling.
const REWIND_AGENT_LOCK_WAIT: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum RewindCancelDisposition {
    Active = 0,
    Cancelled = 1,
    Superseded = 2,
    Disconnected = 3,
}

impl RewindCancelDisposition {
    fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Cancelled,
            2 => Self::Superseded,
            3 => Self::Disconnected,
            _ => Self::Active,
        }
    }
}

pub(super) struct PendingRewindCancel {
    cancel: Arc<AtomicBool>,
    disposition: Arc<AtomicU8>,
}

pub(super) struct RewindRequestContext<'a> {
    pub(super) client_session_id: &'a str,
    pub(super) client_connection_id: &'a str,
    pub(super) client_is_processing: bool,
    pub(super) agent: &'a Arc<Mutex<Agent>>,
    pub(super) provider: &'a Arc<dyn Provider>,
    pub(super) sessions: &'a SessionAgents,
    pub(super) client_connections: &'a Arc<RwLock<HashMap<String, ClientConnectionInfo>>>,
    pub(super) client_count: &'a Arc<RwLock<usize>>,
    pub(super) writer: &'a Arc<Mutex<WriteHalf>>,
    pub(super) swarm_members: &'a Arc<RwLock<HashMap<String, SwarmMember>>>,
    pub(super) swarm_plans: &'a Arc<RwLock<HashMap<String, VersionedPlan>>>,
    pub(super) client_event_tx: &'a mpsc::UnboundedSender<ServerEvent>,
    pub(super) server_name: &'a str,
    pub(super) server_icon: &'a str,
    pub(super) history_ids: HistoryIds,
}

pub(super) fn cancel_pending_rewind_summary(
    slot: &mut Option<PendingRewindCancel>,
    disposition: RewindCancelDisposition,
) {
    if let Some(pending) = slot.take() {
        pending.disposition.store(disposition as u8, Ordering::Release);
        pending.cancel.store(true, Ordering::Release);
    }
}

fn send_client_error(tx: &mpsc::UnboundedSender<ServerEvent>, id: u64, message: String) {
    if tx
        .send(ServerEvent::Error {
            id,
            message,
            retry_after_secs: None,
        })
        .is_err()
    {
        crate::logging::debug(&format!("Rewind error reply id={id} dropped: client channel closed"));
    }
}

async fn lock_agent_for_rewind<'a>(
    ctx: &RewindRequestContext<'a>,
    id: u64,
    busy_msg: &str,
) -> Option<MutexGuard<'a, Agent>> {
    if ctx.client_is_processing || crate::turn_cancel_registry::has_active_turn(ctx.client_session_id) {
        send_client_error(ctx.client_event_tx, id, busy_msg.to_string());
        return None;
    }
    match tokio::time::timeout(REWIND_AGENT_LOCK_WAIT, ctx.agent.lock()).await {
        Ok(guard) => {
            if crate::turn_cancel_registry::has_active_turn(ctx.client_session_id) {
                drop(guard);
                send_client_error(ctx.client_event_tx, id, busy_msg.to_string());
                return None;
            }
            Some(guard)
        }
        Err(_) => {
            send_client_error(ctx.client_event_tx, id, busy_msg.to_string());
            None
        }
    }
}

/// Handle `Request::Rewind`. Returns `false` if writing the direct history reply
/// failed and the connection loop should exit.
pub(super) async fn handle_rewind(
    id: u64,
    message_index: usize,
    summarize: bool,
    rewind_summary_cancel: &mut Option<PendingRewindCancel>,
    ctx: RewindRequestContext<'_>,
) -> bool {
    let Some(mut agent_guard) = lock_agent_for_rewind(&ctx, id, "Cannot rewind while a turn is processing.").await
    else {
        return true;
    };

    cancel_pending_rewind_summary(rewind_summary_cancel, RewindCancelDisposition::Superseded);

    let prepared = match agent_guard.prepare_rewind_with_summary(message_index, summarize) {
        Ok(prepared) => {
            let peer_snapshot = agent_guard.live_history_snapshot_event();
            Ok((prepared, peer_snapshot))
        }
        Err(error) => Err(error),
    };
    drop(agent_guard);

    match prepared {
        Ok((prepared, peer_snapshot)) => {
            crate::logging::info(&format!(
                "Rewound session {} to message {} (removed {})",
                ctx.client_session_id, message_index, prepared.removed
            ));
            super::state::fanout_peer_client_event(
                ctx.swarm_members,
                ctx.client_session_id,
                ctx.client_connection_id,
                peer_snapshot.clone(),
            )
            .await;

            if let Some(pending) = prepared.pending_summary {
                let cancel = Arc::new(AtomicBool::new(false));
                let disposition = Arc::new(AtomicU8::new(RewindCancelDisposition::Active as u8));
                *rewind_summary_cancel = Some(PendingRewindCancel {
                    cancel: Arc::clone(&cancel),
                    disposition: Arc::clone(&disposition),
                });
                let mut cancelled_snapshot = peer_snapshot;
                if let ServerEvent::History(history) = &mut cancelled_snapshot {
                    history.id = id;
                }
                let session_id = ctx.client_session_id.to_string();
                let connection_id = ctx.client_connection_id.to_string();
                let agent = Arc::clone(ctx.agent);
                let provider = Arc::clone(ctx.provider);
                let sessions = Arc::clone(ctx.sessions);
                let client_connections = Arc::clone(ctx.client_connections);
                let client_count = Arc::clone(ctx.client_count);
                let writer = Arc::clone(ctx.writer);
                let swarm_members = Arc::clone(ctx.swarm_members);
                let swarm_plans = Arc::clone(ctx.swarm_plans);
                let client_event_tx = ctx.client_event_tx.clone();
                let server_name = ctx.server_name.to_string();
                let server_icon = ctx.server_icon.to_string();
                let history_ids = ctx.history_ids;
                tokio::spawn(async move {
                    let generated = pending.generate(&cancel).await;
                    match RewindCancelDisposition::from_u8(disposition.load(Ordering::Acquire)) {
                        RewindCancelDisposition::Disconnected => return,
                        RewindCancelDisposition::Superseded => {
                            if client_event_tx.send(ServerEvent::Done { id }).is_err() {
                                crate::logging::debug(&format!(
                                    "Superseded rewind reply id={id} dropped: client channel closed"
                                ));
                            }
                            return;
                        }
                        RewindCancelDisposition::Cancelled => {
                            if client_event_tx.send(cancelled_snapshot).is_err() {
                                crate::logging::debug(&format!(
                                    "Cancelled rewind reply id={id} dropped: client channel closed"
                                ));
                            }
                            send_swarm_plan_to_session(&session_id, &swarm_members, &swarm_plans).await;
                            return;
                        }
                        RewindCancelDisposition::Active => {}
                    }
                    let status_refresh = {
                        let mut agent_guard = agent.lock().await;
                        match RewindCancelDisposition::from_u8(disposition.load(Ordering::Acquire)) {
                            RewindCancelDisposition::Disconnected => return,
                            RewindCancelDisposition::Superseded => {
                                drop(agent_guard);
                                if client_event_tx.send(ServerEvent::Done { id }).is_err() {
                                    crate::logging::debug(&format!(
                                        "Superseded rewind reply id={id} dropped: client channel closed"
                                    ));
                                }
                                return;
                            }
                            RewindCancelDisposition::Cancelled => {
                                drop(agent_guard);
                                if client_event_tx.send(cancelled_snapshot).is_err() {
                                    crate::logging::debug(&format!(
                                        "Cancelled rewind reply id={id} dropped: client channel closed"
                                    ));
                                }
                                send_swarm_plan_to_session(&session_id, &swarm_members, &swarm_plans).await;
                                return;
                            }
                            RewindCancelDisposition::Active => {}
                        }
                        let outcome = agent_guard.finish_rewind_summary(
                            pending.rewound_head.as_deref(),
                            pending.expected_generation,
                            generated,
                        );
                        crate::logging::debug(&format!(
                            "Rewind summary finished for session {session_id}: {outcome:?}"
                        ));
                        matches!(outcome, RewindSummaryOutcome::ProviderError(_))
                            .then(|| agent_guard.live_history_snapshot_event())
                    };
                    if handle_get_history(
                        id,
                        &session_id,
                        false,
                        &agent,
                        &provider,
                        &sessions,
                        &client_connections,
                        &client_count,
                        &writer,
                        &server_name,
                        &server_icon,
                        None,
                        history_ids,
                    )
                    .await
                    .is_err()
                    {
                        return;
                    }
                    send_swarm_plan_to_session(&session_id, &swarm_members, &swarm_plans).await;
                    if let Some(refresh) = status_refresh {
                        super::state::fanout_peer_client_event(&swarm_members, &session_id, &connection_id, refresh)
                            .await;
                    }
                });
                return true;
            }
            if handle_get_history(
                id,
                ctx.client_session_id,
                ctx.client_is_processing,
                ctx.agent,
                ctx.provider,
                ctx.sessions,
                ctx.client_connections,
                ctx.client_count,
                ctx.writer,
                ctx.server_name,
                ctx.server_icon,
                None,
                ctx.history_ids,
            )
            .await
            .is_err()
            {
                return false;
            }
            send_swarm_plan_to_session(ctx.client_session_id, ctx.swarm_members, ctx.swarm_plans).await;
            true
        }
        Err(message) => {
            send_client_error(ctx.client_event_tx, id, message.to_string());
            true
        }
    }
}

/// Handle `Request::RewindUndo`. Returns `false` if writing the direct history
/// reply failed and the connection loop should exit.
pub(super) async fn handle_rewind_undo(
    id: u64,
    rewind_summary_cancel: &mut Option<PendingRewindCancel>,
    ctx: RewindRequestContext<'_>,
) -> bool {
    let Some(mut agent_guard) = lock_agent_for_rewind(&ctx, id, "Cannot undo rewind while a turn is processing.").await
    else {
        return true;
    };

    cancel_pending_rewind_summary(rewind_summary_cancel, RewindCancelDisposition::Superseded);

    let undo_result = agent_guard
        .undo_rewind()
        .map(|restored| (restored, agent_guard.live_history_snapshot_event()));
    drop(agent_guard);

    match undo_result {
        Ok((restored, peer_snapshot)) => {
            crate::logging::info(&format!(
                "Undid rewind for session {} (restored {})",
                ctx.client_session_id, restored
            ));
            if handle_get_history(
                id,
                ctx.client_session_id,
                ctx.client_is_processing,
                ctx.agent,
                ctx.provider,
                ctx.sessions,
                ctx.client_connections,
                ctx.client_count,
                ctx.writer,
                ctx.server_name,
                ctx.server_icon,
                None,
                ctx.history_ids,
            )
            .await
            .is_err()
            {
                return false;
            }
            send_swarm_plan_to_session(ctx.client_session_id, ctx.swarm_members, ctx.swarm_plans).await;
            super::state::fanout_peer_client_event(
                ctx.swarm_members,
                ctx.client_session_id,
                ctx.client_connection_id,
                peer_snapshot,
            )
            .await;
            true
        }
        Err(message) => {
            send_client_error(ctx.client_event_tx, id, message);
            true
        }
    }
}

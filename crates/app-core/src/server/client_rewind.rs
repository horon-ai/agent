use super::client_state::handle_get_history;
use super::foreground_state::HistoryIds;
use super::{ClientConnectionInfo, SessionAgents, SwarmMember, VersionedPlan, send_swarm_plan_to_session};
use crate::agent::Agent;
use crate::protocol::ServerEvent;
use crate::provider::Provider;
use crate::transport::WriteHalf;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{Mutex, RwLock, mpsc};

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

pub(super) fn cancel_pending_rewind_summary(slot: &mut Option<Arc<AtomicBool>>) {
    if let Some(cancel) = slot.take() {
        cancel.store(true, Ordering::Relaxed);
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

/// Handle `Request::Rewind`. Returns `false` if writing the direct history reply
/// failed and the connection loop should exit.
pub(super) async fn handle_rewind(
    id: u64,
    message_index: usize,
    summarize: bool,
    rewind_summary_cancel: &mut Option<Arc<AtomicBool>>,
    ctx: RewindRequestContext<'_>,
) -> bool {
    if ctx.client_is_processing {
        send_client_error(
            ctx.client_event_tx,
            id,
            "Cannot rewind while a turn is processing.".to_string(),
        );
        return true;
    }

    cancel_pending_rewind_summary(rewind_summary_cancel);

    let prepared = {
        let mut agent_guard = ctx.agent.lock().await;
        match agent_guard.prepare_rewind_with_summary(message_index, summarize) {
            Ok(prepared) => {
                let peer_snapshot = agent_guard.live_history_snapshot_event();
                Ok((prepared, peer_snapshot))
            }
            Err(error) => Err(error),
        }
    };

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
                peer_snapshot,
            )
            .await;

            if let Some(pending) = prepared.pending_summary {
                let cancel = Arc::new(AtomicBool::new(false));
                *rewind_summary_cancel = Some(Arc::clone(&cancel));
                let session_id = ctx.client_session_id.to_string();
                let agent = Arc::clone(ctx.agent);
                let provider = Arc::clone(ctx.provider);
                let sessions = Arc::clone(ctx.sessions);
                let client_connections = Arc::clone(ctx.client_connections);
                let client_count = Arc::clone(ctx.client_count);
                let writer = Arc::clone(ctx.writer);
                let swarm_members = Arc::clone(ctx.swarm_members);
                let swarm_plans = Arc::clone(ctx.swarm_plans);
                let server_name = ctx.server_name.to_string();
                let server_icon = ctx.server_icon.to_string();
                let history_ids = ctx.history_ids;
                tokio::spawn(async move {
                    let generated = pending.generate(&cancel).await;
                    {
                        let mut agent_guard = agent.lock().await;
                        let outcome = agent_guard.finish_rewind_summary(pending.rewound_head.as_deref(), generated);
                        crate::logging::debug(&format!(
                            "Rewind summary finished for session {session_id}: {outcome:?}"
                        ));
                    }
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
    rewind_summary_cancel: &mut Option<Arc<AtomicBool>>,
    ctx: RewindRequestContext<'_>,
) -> bool {
    if ctx.client_is_processing {
        send_client_error(
            ctx.client_event_tx,
            id,
            "Cannot undo rewind while a turn is processing.".to_string(),
        );
        return true;
    }

    cancel_pending_rewind_summary(rewind_summary_cancel);

    let undo_result = {
        let mut agent_guard = ctx.agent.lock().await;
        agent_guard
            .undo_rewind()
            .map(|restored| (restored, agent_guard.live_history_snapshot_event()))
    };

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

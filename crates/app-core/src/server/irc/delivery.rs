//! Handing an IRC message to a live session: inject into `subagents` (`task`)
//! queues or busy `swarm`/root sessions, wake idle sessions with auto-turn loop
//! bounds, drain late-arriving `<irc>` interrupts without stranding, and relay
//! a wake turn's answer back to the sender.

use super::super::session_forget::{PendingRelays, register_pending_relays};
use super::super::{
    SessionAgents, SessionInterruptQueues, SwarmEvent, SwarmMember, fanout_session_event,
    live_turn::LiveTurnSwarmContext, live_turn::run_live_turn_if_idle_with_completion,
    queue_soft_interrupt_for_session,
};
use super::{hop, local_peers, relay};
use crate::bus::{Bus, BusEvent, QueuedInputKind};
use crate::protocol::ServerEvent;
use futures::future::BoxFuture;
use horon_agent_agent_runtime::{SoftInterruptQueue, SoftInterruptSource};
use horon_agent_irc_core::{AgentId, Deliver, DeliverResult, Endpoint, IrcMessage, format_envelope};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use tokio::sync::{RwLock, broadcast};

#[derive(Clone)]
struct WakeRuntime {
    sessions: SessionAgents,
    swarm: LiveTurnSwarmContext,
}

static WAKE_RUNTIME: LazyLock<StdMutex<Option<WakeRuntime>>> = LazyLock::new(|| StdMutex::new(None));

fn register_wake_runtime(sessions: &SessionAgents, swarm: LiveTurnSwarmContext) {
    let mut slot = match WAKE_RUNTIME.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    *slot = Some(WakeRuntime {
        sessions: Arc::clone(sessions),
        swarm,
    });
}

fn current_wake_runtime() -> Option<WakeRuntime> {
    let slot = match WAKE_RUNTIME.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    slot.clone()
}

/// Extract queued `<irc ` soft interrupts from `queue` without disturbing user
/// or non-IRC system interrupts.
pub(crate) fn drain_queued_irc_envelopes(queue: &SoftInterruptQueue) -> Vec<String> {
    let mut pending = match queue.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let mut irc = Vec::new();
    let mut kept = Vec::with_capacity(pending.len());
    for item in pending.drain(..) {
        if item.source == SoftInterruptSource::System && item.content.trim_start().starts_with("<irc ") {
            irc.push(item.content);
        } else {
            kept.push(item);
        }
    }
    *pending = kept;
    irc
}

/// Peek whether `queue` currently holds any queued `<irc ` soft interrupt.
pub(crate) fn has_queued_irc_envelope(queue: &SoftInterruptQueue) -> bool {
    let pending = match queue.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    pending
        .iter()
        .any(|item| item.source == SoftInterruptSource::System && item.content.trim_start().starts_with("<irc "))
}

/// Schedule a follow-up wake turn if `<irc ` soft interrupts remain stranded in
/// `queue` after a turn finishes and drops its `Agent` mutex.
pub(crate) fn schedule_stranded_irc_drain(session_id: &str, queue: SoftInterruptQueue) {
    if !has_queued_irc_envelope(&queue) {
        return;
    }
    let Some(runtime) = current_wake_runtime() else {
        return;
    };
    spawn_stranded_irc_drain(session_id.to_string(), queue, runtime);
}

fn spawn_stranded_irc_drain(session_id: String, queue: SoftInterruptQueue, runtime: WakeRuntime) {
    tokio::spawn(async move {
        // Yield once so the finishing turn can release its `Agent` mutex.
        tokio::task::yield_now().await;
        let agent_arc = {
            let guard = runtime.sessions.read().await;
            guard.get(&session_id).cloned()
        };
        let Some(agent_arc) = agent_arc else {
            return;
        };
        // Wait briefly for the finishing turn to drop its mutex, then re-check.
        let lock_guard = agent_arc.lock().await;
        drop(lock_guard);
        try_drain_stranded_irc_now(&session_id, &queue, &runtime).await;
    });
}

async fn try_drain_stranded_irc_now(session_id: &str, queue: &SoftInterruptQueue, runtime: &WakeRuntime) {
    if !has_queued_irc_envelope(queue) {
        return;
    }
    if crate::config::config().server.wake_mode == crate::config::WakeMode::External {
        return;
    }
    let max_auto_turns = crate::config::config().irc.clamped().max_auto_turns;
    let Some(hop_guard) = hop::try_begin_auto_turn(session_id, 0, max_auto_turns) else {
        crate::logging::warn(&format!(
            "irc_auto_turn_cap_reached session={session_id} source=stranded_drain max_auto_turns={max_auto_turns}"
        ));
        return;
    };
    let drained = drain_queued_irc_envelopes(queue);
    if drained.is_empty() {
        return;
    }
    let combined = drained.join("\n");
    let reminder = "Process the queued IRC message(s) above. Reply using the irc tool if needed.".to_string();
    let receiver = run_live_turn_if_idle_with_completion(
        session_id,
        &combined,
        Some(reminder),
        &runtime.sessions,
        runtime.swarm.clone(),
    )
    .await;
    match receiver {
        Some(receiver) => {
            fanout_irc_wake_notice(&runtime.swarm.members, session_id, &combined).await;
            tokio::spawn(async move {
                let _hold_hop = hop_guard;
                drop(receiver.await);
            });
        }
        None => {
            // Another turn started concurrently; restore the envelopes at the front so they are not lost.
            let mut pending = match queue.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            for (index, envelope) in drained.into_iter().enumerate() {
                pending.insert(
                    index,
                    horon_agent_agent_runtime::SoftInterruptMessage {
                        content: envelope,
                        images: Vec::new(),
                        urgent: false,
                        source: SoftInterruptSource::System,
                        client_id: None,
                        input_id: None,
                    },
                );
            }
        }
    }
}

async fn fanout_irc_wake_notice(
    members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    target_session_id: &str,
    envelope: &str,
) {
    fanout_session_event(
        members,
        target_session_id,
        ServerEvent::SoftInterruptInjected {
            content: envelope.to_string(),
            display_role: None,
            point: "irc_wake".to_string(),
            tools_skipped: None,
            client_ids: Vec::new(),
        },
    )
    .await;
}

/// Delivers IRC messages into this daemon's live sessions and active `task`
/// subagent queues.
pub(super) struct SessionDeliver {
    members: Arc<RwLock<HashMap<String, SwarmMember>>>,
    sessions: SessionAgents,
    queues: SessionInterruptQueues,
    swarms_by_id: Arc<RwLock<HashMap<String, HashSet<String>>>>,
    event_history: Arc<RwLock<VecDeque<SwarmEvent>>>,
    event_counter: Arc<AtomicU64>,
    event_tx: broadcast::Sender<SwarmEvent>,
    /// Wake turns whose answer still has to be relayed, per woken session.
    pending_relays: PendingRelays,
}

impl SessionDeliver {
    pub(super) fn new(
        members: Arc<RwLock<HashMap<String, SwarmMember>>>,
        sessions: SessionAgents,
        queues: SessionInterruptQueues,
        swarms_by_id: Arc<RwLock<HashMap<String, HashSet<String>>>>,
        event_history: Arc<RwLock<VecDeque<SwarmEvent>>>,
        event_counter: Arc<AtomicU64>,
        event_tx: broadcast::Sender<SwarmEvent>,
    ) -> Self {
        let pending_relays = Arc::new(StdMutex::new(HashMap::new()));
        register_pending_relays(&pending_relays);
        let swarm_ctx = LiveTurnSwarmContext::new(&members, &swarms_by_id, &event_history, &event_counter, &event_tx);
        register_wake_runtime(&sessions, swarm_ctx);
        Self {
            members,
            sessions,
            queues,
            swarms_by_id,
            event_history,
            event_counter,
            event_tx,
            pending_relays,
        }
    }

    /// The counters shared with session removal; a test hook for observing the
    /// relay mark a wake leaves behind.
    #[cfg(test)]
    pub(super) fn pending_relays(&self) -> PendingRelays {
        Arc::clone(&self.pending_relays)
    }

    fn swarm_context(&self) -> LiveTurnSwarmContext {
        LiveTurnSwarmContext::new(
            &self.members,
            &self.swarms_by_id,
            &self.event_history,
            &self.event_counter,
            &self.event_tx,
        )
    }

    fn wake_runtime(&self) -> WakeRuntime {
        WakeRuntime {
            sessions: Arc::clone(&self.sessions),
            swarm: self.swarm_context(),
        }
    }

    async fn has_session(&self, agent: &str) -> bool {
        self.sessions.read().await.contains_key(agent)
    }
}

fn lock_pending(pending: &StdMutex<HashMap<AgentId, usize>>) -> std::sync::MutexGuard<'_, HashMap<AgentId, usize>> {
    match pending.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

impl Deliver for SessionDeliver {
    fn deliver<'a>(
        &'a self,
        target: &'a Endpoint,
        message: &'a IrcMessage,
        from_parent: bool,
    ) -> BoxFuture<'a, DeliverResult> {
        Box::pin(async move {
            // The envelope's `handle` attribute names the sender, so resolve the
            // sender's friendly name from `local_peers` or its member record.
            let sender_handle = {
                let local_handle = local_peers::sender_meta(message.from.as_ref())
                    .and_then(|meta| meta.handle)
                    .filter(|handle| handle.as_ref() != "parent")
                    .map(|handle| handle.to_string());
                match local_handle {
                    Some(handle) => Some(handle),
                    None => {
                        let members = self.members.read().await;
                        members
                            .get(message.from.as_ref())
                            .and_then(|member| member.friendly_name.clone().or_else(|| member.task_label.clone()))
                    }
                }
            };
            let envelope = format_envelope(message, sender_handle.as_deref());
            let urgent = from_parent && !message.broadcast && !message.progress;

            // `subagents` (`task`) child sessions live in `local_peers` rather
            // than the daemon `sessions` map; deliver straight to their queue.
            if local_peers::is_local_child(target.id.as_ref()) {
                return match local_peers::deliver_to_local_queue(target.id.as_ref(), envelope, urgent) {
                    Some(true) => DeliverResult::Injected,
                    Some(false) => DeliverResult::Errored("soft interrupt queue rejected the message".to_string()),
                    None => DeliverResult::Unavailable(format!("agent \"{}\" has no live local queue", target.id)),
                };
            }

            let reminder = if message.external {
                format!(
                    "External IRC message from {}. Reply with the irc tool: action=send, to=\"{}\", reply_to={}. No one replies on your behalf.",
                    message.from, message.from, message.id
                )
            } else {
                format!(
                    "IRC message from {}. Reply with the irc tool: action=send, to=\"{}\", reply_to={}. No one replies on your behalf.",
                    message.from, message.from, message.id
                )
            };

            let has_daemon_session = self.has_session(target.id.as_ref()).await;
            if crate::config::config().server.wake_mode == crate::config::WakeMode::External {
                if has_daemon_session {
                    fanout_session_event(
                        &self.members,
                        target.id.as_ref(),
                        ServerEvent::WakeRequested {
                            session_id: target.id.to_string(),
                            reason: "irc_delivery".to_string(),
                            notification: envelope,
                        },
                    )
                    .await;
                    return DeliverResult::Woken;
                }
            } else if has_daemon_session {
                let max_auto_turns = crate::config::config().irc.clamped().max_auto_turns;
                // Check if the session is currently idle before consuming an auto-turn hop.
                let is_idle_now = {
                    let guard = self.sessions.read().await;
                    guard
                        .get(target.id.as_ref())
                        .is_some_and(|agent| agent.try_lock().is_ok())
                };
                if is_idle_now {
                    let Some(hop_guard) = hop::try_begin_auto_turn(target.id.as_ref(), message.hop, max_auto_turns)
                    else {
                        crate::logging::warn(&format!(
                            "irc_auto_turn_cap_reached session={} from={} incoming_hop={} max_auto_turns={}",
                            target.id, message.from, message.hop, max_auto_turns
                        ));
                        return DeliverResult::Errored(format!(
                            "auto-turn loop limit ({max_auto_turns}) reached for {}; message buffered in inbox",
                            target.id
                        ));
                    };
                    let wake_hop = hop_guard.hop();
                    let receiver = run_live_turn_if_idle_with_completion(
                        target.id.as_ref(),
                        &envelope,
                        Some(reminder),
                        &self.sessions,
                        self.swarm_context(),
                    )
                    .await;
                    if let Some(receiver) = receiver {
                        fanout_irc_wake_notice(&self.members, target.id.as_ref(), &envelope).await;
                        if !message.broadcast && !message.progress && !message.wake_relay {
                            lock_pending(&self.pending_relays)
                                .entry(Arc::clone(&target.id))
                                .and_modify(|count| *count += 1)
                                .or_insert(1);
                            relay::spawn(
                                receiver,
                                message.clone(),
                                Arc::clone(&self.pending_relays),
                                hop_guard,
                                wake_hop,
                            );
                        } else {
                            tokio::spawn(async move {
                                let _hold_hop = hop_guard;
                                drop(receiver.await);
                            });
                        }
                        return DeliverResult::Woken;
                    }
                    // The session became busy between `is_idle_now` and lock
                    // acquisition; drop `hop_guard` and fall through to busy injection.
                    drop(hop_guard);
                }
            }

            if !has_daemon_session {
                // Standalone parent of an active `task` child may not be in `sessions`.
                if let Some(true) = local_peers::deliver_to_local_queue(target.id.as_ref(), envelope, urgent) {
                    return DeliverResult::Injected;
                }
                return DeliverResult::Unavailable(format!("agent \"{}\" has no live session", target.id));
            }

            let queued = queue_soft_interrupt_for_session(
                target.id.as_ref(),
                envelope,
                urgent,
                SoftInterruptSource::System,
                &self.queues,
                &self.sessions,
            )
            .await;
            if queued {
                Bus::global().publish(BusEvent::SessionInputQueued {
                    session_id: target.id.to_string(),
                    kind: QueuedInputKind::Message,
                });
                // Close the busy -> idle race window: if the session finished its
                // turn right as we pushed into `SoftInterruptQueue`, drain and
                // wake immediately instead of stranding the message.
                let became_idle = {
                    let guard = self.sessions.read().await;
                    guard
                        .get(target.id.as_ref())
                        .is_some_and(|agent| agent.try_lock().is_ok())
                };
                if became_idle {
                    let queue = {
                        let queues = self.queues.read().await;
                        queues.get(target.id.as_ref()).cloned()
                    };
                    if let Some(queue) = queue {
                        try_drain_stranded_irc_now(target.id.as_ref(), &queue, &self.wake_runtime()).await;
                    }
                }
                DeliverResult::Injected
            } else {
                DeliverResult::Errored("soft interrupt queue rejected the message".to_string())
            }
        })
    }

    fn has_pending_input<'a>(&'a self, agent: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            if let Some(pending) = local_peers::has_pending_input(agent)
                && pending
            {
                return true;
            }
            let queue = {
                let queues = self.queues.read().await;
                queues.get(agent).cloned()
            };
            let Some(queue) = queue else {
                return false;
            };
            match queue.lock() {
                Ok(pending) => !pending.is_empty(),
                Err(poisoned) => !poisoned.into_inner().is_empty(),
            }
        })
    }

    fn can_respond<'a>(&'a self, agent: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            if let Some(available) = local_peers::can_respond(agent) {
                return available;
            }
            {
                let members = self.members.read().await;
                match members.get(agent) {
                    Some(member) if matches!(member.status.as_str(), "running" | "spawned") => return true,
                    Some(_) => {}
                    None => return false,
                }
            }
            if self.has_pending_input(agent).await {
                return true;
            }
            lock_pending(&self.pending_relays)
                .get(agent)
                .is_some_and(|count| *count > 0)
        })
    }
}

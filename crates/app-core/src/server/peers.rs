//! The other live attachments of a session: a second terminal, an SDK client.

use super::SwarmMember;
use crate::protocol::ServerEvent;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{RwLock, mpsc};

/// Every live attachment of a session but the one whose request is handled.
#[derive(Clone)]
pub(super) struct Peers(Vec<(String, mpsc::UnboundedSender<ServerEvent>)>);

impl Peers {
    pub(super) async fn of(
        swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
        session_id: &str,
        exclude_connection_id: &str,
    ) -> Self {
        let mut members = swarm_members.write().await;
        let Some(member) = members.get_mut(session_id) else {
            return Self(Vec::new());
        };
        member.event_txs.retain(|_, tx| !tx.is_closed());
        Self(
            member
                .event_txs
                .iter()
                .filter(|(connection_id, _)| connection_id.as_str() != exclude_connection_id)
                .map(|(connection_id, tx)| (connection_id.clone(), tx.clone()))
                .collect(),
        )
    }

    /// How many of them took `event`.
    pub(super) fn tell(&self, event: &ServerEvent) -> usize {
        self.0.iter().filter(|(_, tx)| tx.send(event.clone()).is_ok()).count()
    }

    /// Keep them attached when the session's member entry was made anew.
    pub(super) async fn reattach(&self, swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>, session_id: &str) {
        if let Some(member) = swarm_members.write().await.get_mut(session_id) {
            member.event_txs.extend(self.0.iter().cloned());
        }
    }
}

/// Deliver `event` to every live attachment of `session_id` except the
/// connection that caused it.
pub(super) async fn fanout_peer_client_event(
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    session_id: &str,
    exclude_connection_id: &str,
    event: ServerEvent,
) -> usize {
    super::session_observation::observe_published(session_id, &event);
    Peers::of(swarm_members, session_id, exclude_connection_id)
        .await
        .tell(&event)
}

/// Show the message that starts a turn in every other window of the session.
///
/// The turn's stream events reach all attachments, the message that started it
/// only the connection that sent it.
pub(super) async fn show_prompt(
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    session_id: &str,
    exclude_connection_id: &str,
    content: String,
) {
    if !content.trim().is_empty() {
        let event = ServerEvent::PeerUserMessage { content };
        fanout_peer_client_event(swarm_members, session_id, exclude_connection_id, event).await;
    }
}

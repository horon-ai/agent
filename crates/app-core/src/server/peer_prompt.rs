//! The message that started a turn, for the session's other windows.

use super::SwarmMember;
use crate::protocol::ServerEvent;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Show the message that starts a turn in every other window of the session.
///
/// The turn's stream events reach all attachments, the message that started it
/// only the connection that sent it.
pub(super) async fn show(
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    session_id: &str,
    exclude_connection_id: &str,
    content: String,
) {
    if !content.trim().is_empty() {
        let event = ServerEvent::PeerUserMessage { content };
        super::state::fanout_peer_client_event(swarm_members, session_id, exclude_connection_id, event).await;
    }
}

//! Protocol memory policy stated by an attaching client.
//!
//! A daemon may have been started interactively, so its process environment does
//! not carry the ACP/RPC default. The subscription's mode is authoritative for
//! the session it attaches to.

use crate::agent::Agent;
use std::sync::Arc;
use tokio::sync::Mutex;

/// Apply the subscription's protocol memory policy to the bound session.
///
/// `None` leaves the session's mode alone (a client that did not state one, such
/// as the TUI). `Some(true)` resolves protocol sessions to memory `off` unless
/// they opted in; `Some(false)` restores the interactive resolution.
pub(super) async fn apply_subscribe_memory_mode(agent: &Arc<Mutex<Agent>>, is_protocol_mode: Option<bool>) {
    if let Some(is_protocol_mode) = is_protocol_mode {
        agent.lock().await.apply_protocol_memory_mode(is_protocol_mode).await;
    }
}

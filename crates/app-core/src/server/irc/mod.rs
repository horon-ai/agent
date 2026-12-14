//! Server-side IRC wiring: address resolution across `subagents` and `swarm`
//! modes, external-session consent & `/irc` command, delivery into live
//! sessions, wake-result relay, and the process-global bus install.

pub(crate) mod command;
pub(crate) mod consent;
mod delivery;
mod directory;
pub(crate) mod hop;
pub(crate) mod local_peers;
mod relay;

use super::Server;
use horon_agent_agent_runtime::SoftInterruptQueue;
use horon_agent_irc_core::{IrcBus, IrcLimits};
use std::sync::Arc;
use std::time::Duration;

/// Install the process-global IRC bus for this daemon run.
///
/// Called once from the daemon's run path after the listeners are bound, so
/// constructing a `Server` (which tests do in parallel) never publishes state.
pub(super) fn install(server: &Server) {
    command::register_members(Arc::clone(&server.swarm_state.members));
    let directory = Arc::new(directory::SwarmDirectory::new(Arc::clone(&server.swarm_state.members)));
    let deliver = Arc::new(delivery::SessionDeliver::new(
        Arc::clone(&server.swarm_state.members),
        Arc::clone(&server.sessions),
        Arc::clone(&server.soft_interrupt_queues),
        Arc::clone(&server.swarm_state.swarms_by_id),
        Arc::clone(&server.event_history),
        Arc::clone(&server.event_counter),
        server.swarm_event_tx.clone(),
    ));
    horon_agent_irc_core::global::install(IrcBus::new(limits(), directory, deliver));
}

pub(crate) fn limits() -> IrcLimits {
    let config = crate::config::config().irc.clamped();
    IrcLimits {
        mailbox_cap: config.mailbox_cap,
        max_body_bytes: config.max_body_bytes,
        wait_max: Duration::from_secs(config.wait_max_secs),
        broadcast_concurrency: config.broadcast_concurrency,
        peer_rate_limit: config.peer_rate_limit,
        peer_rate_window: Duration::from_secs(config.peer_rate_window_secs),
        max_auto_turns: config.max_auto_turns,
    }
}

/// Record real user attendance on `session_id`, resetting its consecutive
/// auto-turn hop counter and its root session's external wake budget.
pub(crate) fn note_user_attended(session_id: &str) {
    hop::note_user_turn(session_id);
    let root = local_peers::local_root_of(session_id);
    consent::registry().note_user_attended(&root);
    if root != session_id {
        consent::registry().note_user_attended(session_id);
    }
}

/// Purge all per-session IRC state owned by a removed session.
pub(crate) fn forget_session_state(session_id: &str) {
    hop::forget(session_id);
    local_peers::forget_session(session_id);
    consent::registry().forget_session(session_id);
}

/// Schedule a follow-up drain if `<irc ` soft interrupts remain queued when a
/// turn finishes, preventing late-arriving messages from stranding while idle.
pub(crate) fn schedule_stranded_irc_drain(session_id: &str, queue: SoftInterruptQueue) {
    delivery::schedule_stranded_irc_drain(session_id, queue);
}

#[cfg(test)]
#[path = "test_support_tests.rs"]
mod test_support;

#[cfg(test)]
#[path = "directory_tests.rs"]
mod directory_tests;

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod delivery_tests;

#[cfg(test)]
#[path = "relay_tests.rs"]
mod relay_tests;

#[cfg(test)]
#[path = "subagent_irc_tests.rs"]
mod subagent_irc_tests;

#[cfg(test)]
#[path = "swarm_irc_tests.rs"]
mod swarm_irc_tests;

#[cfg(test)]
#[path = "consent_tests.rs"]
mod consent_tests;

//! `get_message_modes`: report the daemon's `[messages]` delivery modes.
//!
//! The three values are daemon configuration, not session state, so the bridge
//! answers this request without a daemon round trip and without checking that
//! the named session exists. Keeping the answer here also keeps it available on
//! a daemon that predates the request, which is the point of reporting the
//! configuration a client observes rather than asking the daemon to echo it.

use horon_agent_base::config::MessagesConfig;
use horon_agent_harness_api::{ApiEvent, MessageModes, ServerFrame};
use serde_json::Value;

/// Answer `get_message_modes`, or `None` for every other request.
pub(crate) fn reply(request: &Value) -> Option<ServerFrame> {
    if request["req"] != "get_message_modes" {
        return None;
    }
    let reply_to = request["id"].as_u64()?;
    let session_id = match request["session_id"].as_str() {
        Some(session_id) => session_id.to_string(),
        None => String::new(),
    };
    Some(ServerFrame::reply(
        reply_to,
        ApiEvent::MessageModes {
            session_id,
            modes: modes_from(&horon_agent_base::config::config().messages),
        },
    ))
}

/// The wire form of a `[messages]` table.
fn modes_from(config: &MessagesConfig) -> MessageModes {
    MessageModes {
        follow_up_mode: config.follow_up_mode.as_str().to_string(),
        steering_mode: config.steering_mode.as_str().to_string(),
        interrupt_mode: config.interrupt_mode.as_str().to_string(),
    }
}

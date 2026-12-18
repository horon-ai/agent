//! Emitting the repair event an API client sees.
//!
//! The dispatcher knows a call was repaired but has no event sender, and the
//! turn loop has the sender but only the session and call id. The record left
//! under that key bridges them, so this stays a lookup rather than a parameter
//! threaded through every dispatch path.

use crate::protocol::ServerEvent;
use horon_agent_session_types::repair_record::peek;

/// Send `tool_args_repaired` for `call_id` of `session_id` if its arguments
/// were repaired.
///
/// Called next to the append of the call's result, so it must not consume the
/// record: the session takes it a moment later.
pub(crate) fn send(
    event_tx: &tokio::sync::mpsc::UnboundedSender<ServerEvent>,
    session_id: &str,
    call_id: &str,
    name: &str,
) {
    let Some(record) = peek(session_id, call_id) else {
        return;
    };
    // A closed channel means the turn is already over; the record stays for the
    // session to take, so there is nothing left to do with the result.
    drop(event_tx.send(ServerEvent::ToolArgsRepaired {
        id: call_id.to_string(),
        name: name.to_string(),
        original_input: record.original_input,
        changes: record.changes,
    }));
}

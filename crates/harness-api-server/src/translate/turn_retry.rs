//! A `send_message` that continues a failed run.
//!
//! An ordinary message is acknowledged by the daemon when it is received, and its
//! turn is reported through the event stream: `message_accepted`, then deltas,
//! then `turn_done`. A continuation promises something narrower and later — that
//! a new run exists for the run it named — so the daemon holds its ack until it
//! has decided, and that ack is the request's whole answer:
//!
//! * a started continuation acks once its new run exists, which is `ok` routed to
//!   the request id through `pending_simple`;
//! * a refused one (stale, in flight, ineligible) answers with an error on the
//!   same id, before anything was stored or run.
//!
//! It must not take `pending_message_id`: that slot is what turns the ack into a
//! `message_accepted` stream event, and what makes the following `done` a turn
//! boundary. A continuation takes neither, because the caller was already
//! answered by the decision itself.

use serde_json::Value;

use super::*;

/// Whether `request` asks to continue a run rather than start unrelated work.
pub(super) fn continues_run(request: &Value) -> bool {
    request["expected_run_id"]
        .as_str()
        .is_some_and(|value| !value.is_empty())
}

/// Whether this message would start a turn while the one this connection
/// started before it still runs.
///
/// The daemon refuses it too, but only with an event after it was taken, which
/// a client cannot tell from the running turn failing.
pub(super) fn overlaps_a_turn(state: &BridgeState, request: &Value, no_reply: bool) -> bool {
    state.pending_message_id.is_some() && !state.turn_stop_reported && !no_reply && !continues_run(request)
}

/// Record what will answer this `send_message`.
pub(super) fn track_send(state: &mut BridgeState, request: &Value, id: u64, api_id: u64, no_reply: bool) {
    if no_reply {
        state.pending_no_reply_message_id = Some((id, api_id));
    } else if continues_run(request) {
        // Awaiting the daemon's decision, which arrives as its ack (`ok`) or as
        // an error on this same legacy id.
        state.pending_simple.push((id, api_id, SimpleKind::ContinueRun));
    } else {
        state.pending_message_id = Some(id);
        state.peer_turn = if state.observed_turn_active {
            peer_turn::PeerTurn::Ahead
        } else {
            peer_turn::PeerTurn::None
        };
    }
}

/// Carry the named run to the daemon, leaving the field off when none was named.
pub(super) fn forward_run_id(message: &mut Value, request: &Value) {
    if continues_run(request) {
        message["expected_run_id"] = request["expected_run_id"].clone();
    }
}

/// Refuse a continuation the source daemon cannot check, before it is sent.
///
/// A daemon that predates `turn_retry_v1` would ignore `expected_run_id` and
/// run the message as new work, so the bridge answers `unsupported` instead.
pub(crate) fn refuse_unsupported(request: &Value, daemon_supports: bool) -> Option<ServerFrame> {
    (!daemon_supports && request["req"] == "send_message" && continues_run(request)).then(|| {
        ServerFrame::reply(
            request["id"].as_u64().unwrap_or(0),
            ApiEvent::Error {
                code: ErrorCode::Unsupported,
                message: format!(
                    "the source daemon does not support {}",
                    horon_agent_harness_api::CAPABILITY_TURN_RETRY_V1
                ),
                details: None,
            },
        )
    })
}

impl BridgeState {
    /// Drop what is known of the turn this connection started, because the
    /// connection left its session: the end of that turn will not be reported.
    pub(super) fn forget_turn(&mut self) {
        self.pending_message_id = None;
        self.turn_stop_reported = false;
        self.peer_turn = peer_turn::PeerTurn::None;
        self.cancel_tail = Default::default();
        self.pending_soft_interrupt_ids.clear();
    }
}

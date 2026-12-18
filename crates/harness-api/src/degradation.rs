//! The `degradation_receipts` event payload.
//!
//! `history_message_index` and `response_stats` optionality is covered by the
//! tests beside this module; the payload itself lives in its own file so the
//! event enum, already at its size budget, grows by one arm rather than by the
//! receipt shape too.

use horon_agent_session_types::DegradationReceipt;
use serde::{Deserialize, Serialize};

/// What one request lost to provider schema constraints, anchored to the stored
/// assistant message it produced.
///
/// Additive: a client that does not know the event ignores it, and the message
/// keeps its usual content either way.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DegradationReceiptsEvent {
    pub session_id: String,
    /// The stored assistant message this request produced.
    pub message_id: String,
    /// One entry per distinct loss in the session, not per request.
    pub receipts: Vec<DegradationReceipt>,
}

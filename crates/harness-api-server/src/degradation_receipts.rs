//! The `degradation_receipts` frame.
//!
//! Kept out of [`translate`](crate::translate)'s match so that file, already at
//! its size budget, does not grow for an event most turns never send.

use horon_agent_harness_api::degradation::DegradationReceiptsEvent;
use horon_agent_harness_api::{ApiEvent, ServerFrame};
use horon_agent_session_types::DegradationReceipt;
use serde_json::Value;

/// Frame for an assistant message whose request was narrowed to fit the
/// provider.
pub(crate) fn frames(session_id: String, event: &Value) -> Vec<ServerFrame> {
    // The daemon writes this list itself, so one that does not decode is a bug
    // on that side. Send nothing rather than an empty list that would claim the
    // request lost nothing; the receipts stay on the stored message either way.
    let Ok(receipts) = serde_json::from_value::<Vec<DegradationReceipt>>(event["receipts"].clone()) else {
        return Vec::new();
    };
    vec![ServerFrame::event(ApiEvent::DegradationReceipts(
        DegradationReceiptsEvent {
            session_id,
            message_id: event["id"].as_str().unwrap_or("").to_string(),
            receipts,
        },
    ))]
}

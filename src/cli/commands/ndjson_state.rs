//! What `run --ndjson` gathers from the event stream for its closing record.

use crate::protocol::ServerEvent;

#[derive(Debug, Default)]
pub(super) struct NdjsonRunState {
    pub(super) text: String,
    /// Where the text of the response being streamed starts.
    pub(super) attempt_start: usize,
    pub(super) session_id: Option<String>,
    pub(super) upstream_provider: Option<String>,
    pub(super) connection_type: Option<String>,
    pub(super) connection_phase: Option<String>,
    pub(super) status_detail: Option<String>,
    pub(super) usage: crate::agent::TokenUsage,
    pub(super) approval_requests: std::collections::BTreeMap<String, String>,
}

impl NdjsonRunState {
    /// The response completed, so a later retry leaves its text alone.
    pub(super) fn keep_attempt(&mut self) {
        self.attempt_start = self.text.len();
    }

    /// A rolled-back response is streamed again from the top: its partial text
    /// is not part of the answer.
    pub(super) fn discard_attempt(&mut self, event: &ServerEvent) {
        if matches!(event, ServerEvent::RetryRollback { .. }) && self.text.is_char_boundary(self.attempt_start) {
            self.text.truncate(self.attempt_start);
        }
    }
}

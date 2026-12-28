//! What `run --ndjson` gathers from the event stream for its closing record.

use crate::protocol::{ServerEvent, TokenUsageTotals};

#[derive(Debug, Default)]
pub(super) struct NdjsonRunState {
    pub(super) text: String,
    /// Where the text of the response being streamed starts.
    pub(super) attempt_start: usize,
    /// The last response was cut off at a length limit, so the next goes on in
    /// the middle of its text.
    pub(super) cut_off: bool,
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
    pub(super) fn keep_attempt(&mut self, stop_reason: Option<&str>) {
        self.attempt_start = self.text.len();
        self.cut_off =
            stop_reason.is_some_and(|reason| crate::server::foreground_state::OUTPUT_LIMIT_STOPS.contains(&reason));
    }

    /// Add streamed text. Each response is a paragraph of its own.
    pub(super) fn append(&mut self, text: &str) {
        if self.text.len() == self.attempt_start && self.attempt_start > 0 && !self.cut_off && !text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(text);
    }

    /// A rolled-back response is streamed again from the top: its partial text
    /// is not part of the answer.
    pub(super) fn discard_attempt(&mut self, event: &ServerEvent) {
        if matches!(event, ServerEvent::RetryRollback { .. }) && self.text.is_char_boundary(self.attempt_start) {
            self.text.truncate(self.attempt_start);
        }
    }
}

/// What a whole run used, every request of it, beside `usage` of the last one.
#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct TotalUsage {
    requests: usize,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
}

impl TotalUsage {
    /// What was added to the session's totals since `before`.
    pub(super) fn since(before: &TokenUsageTotals, now: &TokenUsageTotals) -> Self {
        Self {
            requests: now
                .messages_with_token_usage
                .saturating_sub(before.messages_with_token_usage),
            input_tokens: now.input_tokens.saturating_sub(before.input_tokens),
            output_tokens: now.output_tokens.saturating_sub(before.output_tokens),
            cache_read_input_tokens: now
                .cache_read_input_tokens
                .saturating_sub(before.cache_read_input_tokens),
            cache_creation_input_tokens: now
                .cache_creation_input_tokens
                .saturating_sub(before.cache_creation_input_tokens),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_response_is_a_paragraph_and_a_cut_one_goes_on() {
        let mut state = NdjsonRunState::default();
        state.append("one ");
        state.append("two");
        state.keep_attempt(Some("tool_calls"));
        state.append("three");
        state.keep_attempt(Some("length"));
        state.append("fold");
        assert_eq!(state.text, "one two\n\nthreefold");
    }
}

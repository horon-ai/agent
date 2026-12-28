//! The context window a server states when it refuses a request that is too long.
//!
//! A local server runs a model with the window its operator chose, which no
//! model list says. Its refusal does. From then on the session is compacted
//! before the window is full instead of after each refusal.

use horon_agent_provider_core::failover::context_limit::is_context_limit_error;
use std::collections::HashMap;
use std::sync::Mutex;

/// Words the window stands right behind, in the servers' own spelling.
const BEFORE_THE_WINDOW: &[&str] = &[
    "\"n_ctx\"",
    "available context size",
    "maximum context length",
    "maximum model length",
    "maximum prompt length",
    "context length of only",
    "number of tokens allowed",
    "configured limit",
];

/// A smaller number is not a window an agent can work in, but another count.
const SMALLEST: usize = 2048;

#[derive(Debug, Default)]
pub(super) struct LearnedWindows(Mutex<HashMap<String, usize>>);

impl LearnedWindows {
    pub(super) fn get(&self, model: &str) -> Option<usize> {
        let learned = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        learned.get(model).copied()
    }

    /// Remember the window in a refusal, when it is below the `assumed` one.
    pub(super) fn learn(&self, error_body: &str, model: &str, assumed: usize) {
        if let Some(window) = stated_window(error_body).filter(|window| *window < assumed) {
            horon_agent_logging::info(&format!(
                "{model}: the server states a context window of {window} tokens, not {assumed}. \
                 `context_window` in the profile's models sets it from the start."
            ));
            let mut learned = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            learned.insert(model.to_string(), window);
        }
    }
}

fn stated_window(error_body: &str) -> Option<usize> {
    if !is_context_limit_error(error_body) {
        return None;
    }
    let lower = error_body.to_ascii_lowercase();
    BEFORE_THE_WINDOW
        .iter()
        .filter_map(|words| lower.split_once(words))
        .filter_map(|(_, behind)| first_number(behind))
        .find(|window| *window >= SMALLEST)
}

/// The number that follows within a few words, with or without separators.
fn first_number(text: &str) -> Option<usize> {
    let start = text.find(|c: char| c.is_ascii_digit()).filter(|start| *start <= 16)?;
    text[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, ',' | '_'))
        .filter_map(|c| c.to_digit(10))
        .try_fold(0usize, |number, digit| {
            number.checked_mul(10)?.checked_add(digit as usize)
        })
}

#[cfg(test)]
mod tests {
    use super::{LearnedWindows, stated_window};

    #[test]
    fn the_window_is_read_from_the_refusal_and_not_the_other_counts() {
        for (body, window) in [
            (
                r#"{"error":{"code":400,"message":"request (9000 tokens) exceeds the available context size (8192 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":9000,"n_ctx":8192}}"#,
                Some(8192),
            ),
            (
                "This model's maximum context length is 131072 tokens. However, you requested 135000 tokens (130904 in the messages, 4096 in the completion).",
                Some(131_072),
            ),
            (
                "The input token count (1200000) exceeds the maximum number of tokens allowed (1,048,576).",
                Some(1_048_576),
            ),
            (
                "The decoder prompt (length 50000) is longer than the maximum model length of 40960.",
                Some(40_960),
            ),
            ("prompt is too long: 210000 tokens > 200000 maximum", None),
            (
                "Rate limit exceeded. The maximum context length is not the cause.",
                None,
            ),
        ] {
            assert_eq!(stated_window(body), window, "{body}");
        }
    }

    #[test]
    fn a_learned_window_only_shrinks_the_assumed_one() {
        let learned = LearnedWindows::default();
        learned.learn("maximum context length is 262144 tokens", "m", 200_000);
        assert_eq!(learned.get("m"), None);
        learned.learn("maximum context length is 32768 tokens", "m", 200_000);
        assert_eq!(learned.get("m"), Some(32_768));
    }
}

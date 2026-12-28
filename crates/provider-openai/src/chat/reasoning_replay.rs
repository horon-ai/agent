//! Whether a chat endpoint wants the model's earlier reasoning back.
//!
//! Chat Completions has no rule for `reasoning_content` in a request. DeepSeek
//! and Kimi refuse a thinking conversation with tools that leaves it out, some
//! servers refuse the unknown field, and most ignore it. So the two families
//! that ask for it get it from the start, and a refusal that names the field
//! turns it on or off for that model.

use horon_agent_message_types::{ContentBlock, Message, Role};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Default)]
pub(super) struct ReasoningReplay {
    learned: Mutex<HashMap<String, bool>>,
}

impl ReasoningReplay {
    pub(super) fn wanted(&self, model: &str) -> bool {
        let learned = self.learned.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        learned.get(model).copied().unwrap_or_else(|| asks_for_reasoning(model))
    }

    /// Whether the refusal was about the field and the request is worth sending
    /// once more the other way.
    pub(super) fn learn(&self, status: u16, error_body: &str, model: &str) -> bool {
        if !matches!(status, 400 | 422) || !error_body.to_ascii_lowercase().contains("reasoning_content") {
            return false;
        }
        let sent = self.wanted(model);
        let mut learned = self.learned.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // Refused with the field before, and now without it.
        if !sent && learned.contains_key(model) {
            return false;
        }
        learned.insert(model.to_string(), !sent);
        true
    }
}

/// The families that document the field as required. DeepSeek-R1 refuses it.
fn asks_for_reasoning(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    (model.contains("deepseek") && !model.contains("r1")) || model.contains("kimi")
}

/// `messages` with the reasoning of each assistant message as its first block.
///
/// The text comes from the readable trace every answer is stored with.
pub(super) fn with_reasoning_first(messages: &[Message]) -> Vec<Message> {
    let mut messages = messages.to_vec();
    for message in messages.iter_mut().filter(|message| message.role == Role::Assistant) {
        let mut reasoning = String::new();
        message.content.retain(|block| match block {
            ContentBlock::Reasoning { text } | ContentBlock::ReasoningTrace { text } => {
                reasoning.push_str(text);
                false
            }
            ContentBlock::OpenAIReasoning { .. } => false,
            _ => true,
        });
        if !reasoning.trim().is_empty() {
            let block = ContentBlock::OpenAIReasoning {
                id: String::new(),
                summary: vec![reasoning],
                encrypted_content: None,
                status: None,
            };
            message.content.insert(0, block);
        }
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::request::build_chat_completions_request_reporting;
    use serde_json::{Value, json};

    fn tool_turn() -> Vec<Message> {
        let message = |role, content| Message {
            role,
            content,
            timestamp: None,
            tool_duration_ms: None,
        };
        let text = |text: &str| ContentBlock::Text {
            text: text.into(),
            cache_control: None,
        };
        let trace = |text: &str| ContentBlock::ReasoningTrace { text: text.into() };
        let call = |id: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "read".into(),
            input: json!({}),
            thought_signature: None,
        };
        let result = |id: &str| ContentBlock::tool_result(id, "ok", None);
        vec![
            message(Role::User, vec![text("go")]),
            message(
                Role::Assistant,
                vec![text("looking"), trace("why one"), call("a"), call("b")],
            ),
            message(Role::User, vec![result("a"), result("b")]),
            message(Role::Assistant, vec![call("c")]),
            message(Role::User, vec![result("c")]),
            message(Role::Assistant, vec![trace("why two"), text("done")]),
        ]
    }

    fn assistant_messages(replay: bool) -> Vec<Value> {
        let body = build_chat_completions_request_reporting("m", &tool_turn(), &[], "", None, replay, None);
        let messages = body["messages"].as_array().cloned().unwrap_or_default();
        messages
            .into_iter()
            .filter(|message| message["role"] == "assistant")
            .collect()
    }

    #[test]
    fn every_assistant_message_carries_the_reasoning_it_was_streamed_with() {
        let sent = assistant_messages(true);
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0]["reasoning_content"], "why one");
        assert_eq!(sent[0]["content"], "looking");
        assert_eq!(sent[0]["tool_calls"].as_array().map(Vec::len), Some(2));
        assert_eq!(sent[1]["reasoning_content"], " ");
        assert_eq!(sent[2]["reasoning_content"], "why two");
        let plain = assistant_messages(false);
        assert_eq!(plain.len(), 3);
        assert!(plain.iter().all(|message| message.get("reasoning_content").is_none()));
    }

    #[test]
    fn a_refusal_about_the_field_turns_it_around_once() {
        let missing = "The `reasoning_content` in the thinking mode must be passed back to the API.";
        let replay = ReasoningReplay::default();
        assert!(replay.wanted("deepseek-flash") && replay.wanted("kimi-k3"));
        assert!(!replay.wanted("deepseek-r1") && !replay.wanted("my-model"));
        assert!(!replay.learn(400, "context too long", "my-model"));
        assert!(!replay.learn(500, missing, "my-model"));
        assert!(replay.learn(400, missing, "my-model"));
        assert!(replay.wanted("my-model"));
        assert!(replay.learn(400, "unknown field reasoning_content", "my-model"));
        assert!(!replay.wanted("my-model"));
        assert!(!replay.learn(400, missing, "my-model"));
    }
}

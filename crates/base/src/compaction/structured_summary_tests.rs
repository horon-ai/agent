use super::source_projection::{SourceMessage, SourceProjection};
use super::summary::{SummaryLimits, generate_structured_summary};
use super::*;
use crate::provider::{EventStream, Provider};
use horon_agent_provider_core::SimpleCompletionUsage;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const SCRIPTED_WINDOW: usize = 200_000;

enum ScriptedResponse {
    Text(String),
}

struct ScriptedProvider {
    responses: Mutex<VecDeque<ScriptedResponse>>,
    prompts: Mutex<Vec<String>>,
    window: usize,
}

impl ScriptedProvider {
    fn new(responses: Vec<ScriptedResponse>, window: usize) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            prompts: Mutex::new(Vec::new()),
            window,
        }
    }

    fn next(&self, prompt: &str) -> Result<String> {
        self.prompts.lock().expect("prompts lock").push(prompt.to_string());
        match self.responses.lock().expect("responses lock").pop_front() {
            Some(ScriptedResponse::Text(text)) => Ok(text),
            None => Err(anyhow::anyhow!("scripted provider exhausted")),
        }
    }
}

#[async_trait::async_trait]
impl Provider for ScriptedProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Ok(Box::pin(futures::stream::empty()))
    }

    fn name(&self) -> &str {
        "scripted-summary"
    }

    fn model(&self) -> String {
        "scripted-summary-model".to_string()
    }

    fn context_window(&self) -> usize {
        self.window
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(ScriptedProvider::new(Vec::new(), self.window))
    }

    async fn complete_simple(&self, prompt: &str, _system: &str) -> Result<String> {
        self.next(prompt)
    }

    async fn complete_simple_with_usage(&self, prompt: &str, _system: &str) -> Result<(String, SimpleCompletionUsage)> {
        let text = self.next(prompt)?;
        Ok((
            text,
            SimpleCompletionUsage {
                input_tokens: Some(1_111),
                output_tokens: Some(222),
                cache_read_input_tokens: None,
                cache_creation_input_tokens: None,
            },
        ))
    }
}

fn text_message(role: Role, text: &str) -> Message {
    Message {
        role,
        content: vec![ContentBlock::Text {
            text: text.to_string(),
            cache_control: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn tool_call(id: &str, name: &str, input: serde_json::Value) -> Message {
    Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: id.to_string(),
            name: name.to_string(),
            input,
            thought_signature: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn tool_result(id: &str, content: &str) -> Message {
    Message {
        role: Role::User,
        content: vec![ContentBlock::ToolResult {
            tool_use_id: id.to_string(),
            content: content.to_string(),
            is_error: None,
            verdict: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn sourced(event_id: &str, message: Message) -> SourceMessage {
    SourceMessage {
        event_id: Some(event_id.to_string()),
        content_hash: Some(format!("hash-{event_id}")),
        message,
    }
}

fn artifact_json(goal: &str, next_action: &str) -> String {
    json!({
        "goal": goal,
        "done": ["implemented the generator"],
        "incomplete": ["wiring the scheduler"],
        "cancelled": ["dropping the legacy prompt"],
        "files": [{"path": "crates/base/src/compaction/summary.rs", "note": "generator"}],
        "evidence": ["cargo test structured_summary"],
        "decisions": ["typed JSON artifact over free prose"],
        "next_action": next_action,
    })
    .to_string()
}

fn limits(_tail_budget: usize) -> SummaryLimits {
    SummaryLimits::for_window_with_reserve(SCRIPTED_WINDOW, 4_000)
}

fn digest_of(entries: &[(&str, &str)]) -> String {
    let parts: Vec<serde_json::Value> = entries
        .iter()
        .map(|(event_id, content_hash)| json!({"event_id": event_id, "content_hash": content_hash}))
        .collect();
    horon_agent_session_store::canonical_digest_of_values(&parts).expect("digest")
}

fn conversation() -> SourceProjection {
    SourceProjection::from_source_messages(vec![
        sourced("e1", text_message(Role::User, "build the event store")),
        sourced("e2", text_message(Role::Assistant, "on it")),
        sourced(
            "e3",
            tool_call(
                "call-1",
                "read",
                json!({"path": "crates/base/src/compaction/summary.rs"}),
            ),
        ),
        sourced("e4", tool_result("call-1", "fn generate_structured_summary() {}")),
        sourced("e5", text_message(Role::Assistant, "wrote the generator")),
        sourced("e6", text_message(Role::User, "now wire the scheduler")),
    ])
}

#[tokio::test]
async fn structured_summary_parses_typed_artifact_and_binds_source() {
    let projection = conversation();
    let provider = ScriptedProvider::new(
        vec![ScriptedResponse::Text(artifact_json(
            "ship task 12",
            "run the compaction suites",
        ))],
        SCRIPTED_WINDOW,
    );

    let bound = generate_structured_summary(&provider, &projection, projection.len(), None, &limits(20_000))
        .await
        .expect("summary");

    assert_eq!(bound.artifact.goal, "ship task 12");
    assert_eq!(bound.artifact.done, vec!["implemented the generator"]);
    assert_eq!(bound.artifact.next_action, "run the compaction suites");
    assert!(bound.summary_text.contains("## Goal"));
    assert!(bound.summary_text.contains("## Next action"));
    assert!(bound.summary_text.contains("typed JSON artifact over free prose"));

    assert_eq!(bound.covered.end(), 5, "the newest user message stays verbatim");
    assert_eq!(bound.covered_event_ids, vec!["e1", "e2", "e3", "e4", "e5"]);
    assert_eq!(bound.covered_through_event_id.as_deref(), Some("e5"));
    assert_eq!(bound.first_kept_event_id.as_deref(), Some("e6"));
    assert_eq!(
        bound.source_prefix_digest.as_deref(),
        Some(
            digest_of(&[
                ("e1", "hash-e1"),
                ("e2", "hash-e2"),
                ("e3", "hash-e3"),
                ("e4", "hash-e4"),
                ("e5", "hash-e5")
            ])
            .as_str()
        )
    );
    assert_eq!(bound.input_tokens, Some(1_111));
    assert_eq!(bound.output_tokens, Some(222));
    assert_eq!(bound.shrink_attempts, 0);
    assert_eq!(bound.restoration.entries.len(), 1);
    assert_eq!(
        bound.restoration.entries[0].path,
        "crates/base/src/compaction/summary.rs"
    );
    assert_eq!(bound.restoration.entries[0].kind, "file");
    assert!(bound.restoration.total_bytes <= 50_000);
}

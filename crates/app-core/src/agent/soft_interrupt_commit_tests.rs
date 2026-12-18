use super::*;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use horon_agent_agent_runtime::{SoftInterruptMessage, SoftInterruptSource};

use crate::provider::EventStream;
use crate::tool::{ConcurrencyClass, Registry, Tool, ToolOutput};

fn message(content: &str) -> SoftInterruptMessage {
    SoftInterruptMessage {
        content: content.to_string(),
        images: Vec::new(),
        urgent: false,
        source: SoftInterruptSource::User,
        client_id: None,
        input_id: None,
    }
}

fn stored_contents(session_id: &str) -> Vec<String> {
    crate::soft_interrupt_store::load(session_id)
        .expect("soft interrupt store")
        .into_iter()
        .map(|message| message.content)
        .collect()
}

struct EchoTool;

#[async_trait::async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "read"
    }

    fn description(&self) -> &str {
        "soft interrupt commit test double"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn concurrency_class(&self) -> ConcurrencyClass {
        ConcurrencyClass::Ordered
    }

    async fn execute(&self, _input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::new("ok"))
    }
}

enum Round {
    Stream(Vec<StreamEvent>),
}

#[derive(Clone)]
struct ScriptedProvider {
    rounds: Arc<Mutex<VecDeque<Round>>>,
}

impl ScriptedProvider {
    fn new(rounds: Vec<Round>) -> Self {
        Self {
            rounds: Arc::new(Mutex::new(rounds.into())),
        }
    }

    fn next_events(&self) -> Result<EventStream> {
        let round = self.rounds.lock().unwrap().pop_front().unwrap_or(Round::Stream(vec![
            StreamEvent::TextDelta("done".into()),
            StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".into()),
            },
        ]));
        let Round::Stream(events) = round;
        Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
    }
}

#[async_trait::async_trait]
impl Provider for ScriptedProvider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        self.next_events()
    }

    async fn complete_split(
        &self,
        _: &[Message],
        _: &[ToolDefinition],
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> Result<EventStream> {
        self.next_events()
    }

    fn name(&self) -> &str {
        "soft-interrupt-commit-test"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

fn round_end() -> StreamEvent {
    StreamEvent::MessageEnd {
        stop_reason: Some("end_turn".into()),
    }
}

fn text_round() -> Vec<StreamEvent> {
    vec![StreamEvent::TextDelta("done".into()), round_end()]
}

fn tool_round(id: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::ToolUseStart {
            id: id.into(),
            name: "read".into(),
        },
        StreamEvent::ToolInputDeltaFor {
            id: id.into(),
            delta: "{\"file_path\":\"a\"}".into(),
        },
        StreamEvent::ToolUseEndFor { id: id.into() },
        round_end(),
    ]
}

async fn agent_with(rounds: Vec<Round>) -> (Agent, Arc<ScriptedProvider>) {
    let provider = Arc::new(ScriptedProvider::new(rounds));
    let registry = Registry::empty();
    registry
        .register("read".to_string(), Arc::new(EchoTool) as Arc<dyn Tool>)
        .await;
    let mut agent = Agent::new(provider.clone(), registry);
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "go".into(),
            cache_control: None,
        }],
    );
    (agent, provider)
}

fn transcript_occurrences(agent: &Agent, needle: &str) -> usize {
    agent
        .session
        .active_context()
        .iter()
        .flat_map(|message| message.content.iter())
        .filter(|block| match block {
            ContentBlock::Text { text, .. } => text.contains(needle),
            _ => false,
        })
        .count()
}

#[tokio::test]
async fn commit_after_successful_turn_clears_disk() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    let (mut agent, _provider) =
        agent_with(vec![Round::Stream(tool_round("call-a")), Round::Stream(text_round())]).await;
    let session_id = agent.session_id().to_string();
    agent.queue_soft_interrupt("keep me once".into(), Vec::new(), false, SoftInterruptSource::User);
    crate::soft_interrupt_store::append(&session_id, message("keep me once")).expect("seed the disk copy");
    assert_eq!(stored_contents(&session_id), vec!["keep me once"]);

    let injected = agent.inject_soft_interrupts(None).await;
    assert_eq!(injected.len(), 1);
    assert_eq!(
        agent.soft_interrupt_queue().in_flight_len(),
        1,
        "an injected message is staged as in flight until the turn settles"
    );
    assert_eq!(agent.soft_interrupt_queue().pending_len(), 0);

    agent.run_turn(false).await.expect("the turn completes");

    assert_eq!(
        agent.soft_interrupt_queue().in_flight_len(),
        0,
        "a successful turn commits the messages it injected"
    );
    assert!(
        stored_contents(&session_id).is_empty(),
        "the disk copy is cleared once the turn committed, got {:?}",
        stored_contents(&session_id)
    );
    assert_eq!(
        transcript_occurrences(&agent, "keep me once"),
        1,
        "the injected message stays in the transcript exactly once"
    );

    let again = agent.inject_soft_interrupts(None).await;
    assert!(again.is_empty(), "a committed message is never injected a second time");
}

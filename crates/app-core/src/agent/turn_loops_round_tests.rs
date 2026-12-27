use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use tokio::sync::mpsc;

use tokio_stream::wrappers::ReceiverStream;

use crate::provider::EventStream;

use crate::tool::{ConcurrencyClass, Tool, ToolEffects, ToolOutput};

use super::*;

/// Provider whose first request is a scripted stream and whose later requests
/// answer with plain text, so one turn runs exactly one tool round.
#[derive(Clone)]
struct RoundProvider(Arc<Mutex<Option<mpsc::Receiver<Result<StreamEvent>>>>>);

#[async_trait::async_trait]
impl Provider for RoundProvider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        if let Some(rx) = self.0.lock().unwrap().take() {
            Ok(Box::pin(ReceiverStream::new(rx)))
        } else {
            Ok(Box::pin(futures::stream::iter([
                Ok(StreamEvent::TextDelta("done".into())),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".into()),
                }),
            ])))
        }
    }

    fn name(&self) -> &str {
        "round-scheduler-test"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

struct RoundTool {
    name: &'static str,
    class: ConcurrencyClass,
}

#[async_trait::async_trait]
impl Tool for RoundTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "turn_loops scheduler test double"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn concurrency_class(&self) -> ConcurrencyClass {
        self.class
    }

    /// The scheduler groups by declared effects, so this double has to report
    /// the effects its class stands for; the default (a write barrier) would
    /// serialize every call it is meant to run beside another.
    fn effects(&self) -> ToolEffects {
        match self.class {
            ConcurrencyClass::Concurrent => ToolEffects::read(),
            ConcurrencyClass::Ordered => ToolEffects::write(),
        }
    }

    async fn execute(&self, input: Value, _: ToolContext) -> Result<ToolOutput> {
        let key = input["key"].as_str().unwrap_or_default();
        Ok(ToolOutput::new(format!("{}:{}", self.name, key)))
    }
}

fn tool_use_events(id: &str, name: &str, input: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::ToolUseStart {
            id: id.into(),
            name: name.into(),
        },
        StreamEvent::ToolInputDeltaFor {
            id: id.into(),
            delta: input.into(),
        },
        StreamEvent::ToolUseEndFor { id: id.into() },
    ]
}

fn round_end() -> StreamEvent {
    StreamEvent::MessageEnd {
        stop_reason: Some("tool_use".into()),
    }
}

async fn registry_with(tools: Vec<RoundTool>) -> Registry {
    let registry = Registry::empty();
    for tool in tools {
        registry
            .register(tool.name.to_string(), Arc::new(tool) as Arc<dyn Tool>)
            .await;
    }
    registry
}

fn provider_pair() -> (Arc<RoundProvider>, mpsc::Sender<Result<StreamEvent>>) {
    let (tx, rx) = mpsc::channel(64);
    let provider = Arc::new(RoundProvider(Arc::new(Mutex::new(Some(rx)))));
    (provider, tx)
}

fn tool_result_sequence(agent: &Agent) -> Vec<(String, String, Option<bool>)> {
    agent
        .session
        .active_context()
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
                ..
            } => Some((tool_use_id.clone(), content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// End-to-end coverage through the real `run_turn` entry point (plan todo 14).
//
// The provider, the scripted message and the tool doubles come from
// `agent_tests.rs`, shared with the streaming loop's module, so both loops are
// driven by the same script instead of two near-copies. Every assertion here
// is structural: request order in the transcript, one start and one terminal
// event per call, and observed group size. Timing appears once, as a ratio
// between two members that each wait 400 ms.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Plan todos 33 and 35: the second net for polling, and the round budget for
// SDK-answered results.
// ---------------------------------------------------------------------------

/// A tool-scoped `[[stream_rules]]` entry refuses the call before it runs and
/// reports the rule, while a turn-repeat rule leaves no ledger entry behind.
#[tokio::test]
async fn tool_scope_stream_rule_blocks_a_write_call() {
    let sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    std::fs::write(
        sandbox.root().join("config.toml"),
        r#"
[features]
stream_rules = true

[[stream_rules]]
id = "no-unwrap"
pattern = "unwrap\\(\\)"
body = "Use the ? operator instead of unwrap()."
scope = ["tool:write"]
"#,
    )
    .expect("config");
    crate::config::invalidate_config_cache();

    let registry = registry_with(vec![RoundTool {
        name: "write",
        class: ConcurrencyClass::Ordered,
    }])
    .await;
    let (provider, tx) = provider_pair();
    let mut agent = Agent::new(provider, registry);
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "write a file containing unwrap()".into(),
            cache_control: None,
        }],
    );

    for event in tool_use_events("call-a", "write", "{\"key\":\"x.unwrap()\"}")
        .into_iter()
        .chain([round_end()])
    {
        tx.send(Ok(event)).await.unwrap();
    }
    drop(tx);

    agent.run_turn(false).await.unwrap();

    let results = tool_result_sequence(&agent);
    assert_eq!(results.len(), 1, "the refused call still owes one result: {results:?}");
    assert_eq!(results[0].0, "call-a");
    assert!(
        results[0]
            .1
            .starts_with("Blocked by rule \"no-unwrap\": Use the ? operator instead of unwrap()."),
        "got {:?}",
        results[0].1
    );
    assert_eq!(results[0].2, Some(true), "a blocked call is an error result");
    assert!(!results[0].1.starts_with("write:"), "the tool must not have executed");
    assert!(
        agent.session.stream_rule_ledger.is_empty(),
        "a turn-repeat rule records no ledger entry"
    );
}

#[tokio::test]
async fn text_scope_stream_rule_aborts_and_retries_in_blocking_turn() {
    let sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    std::fs::write(
        sandbox.root().join("config.toml"),
        r#"
[features]
stream_rules = true

[[stream_rules]]
id = "no-forbidden"
pattern = "FORBIDDEN_PHRASE"
body = "Reply with SAFE_REPLY instead."
"#,
    )
    .expect("config");
    crate::config::invalidate_config_cache();

    let registry = registry_with(Vec::new()).await;
    let (provider, tx) = provider_pair();
    let mut agent = Agent::new(provider, registry);
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "say hello".into(),
            cache_control: None,
        }],
    );

    for event in [
        StreamEvent::TextDelta("bad FORBIDDEN_PHRASE here".into()),
        StreamEvent::MessageEnd {
            stop_reason: Some("end_turn".into()),
        },
    ] {
        tx.send(Ok(event)).await.unwrap();
    }
    drop(tx);

    agent.run_turn(false).await.unwrap();

    let assistant_texts: Vec<String> = agent
        .session
        .active_context()
        .iter()
        .filter(|message| message.role == Role::Assistant)
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(assistant_texts, vec!["done".to_string()]);
    assert!(
        agent.session.active_context().iter().any(|message| {
            message.content.iter().any(|block| match block {
                ContentBlock::Text { text, .. } => text.contains("Reply with SAFE_REPLY instead."),
                _ => false,
            })
        }),
        "expected injected stream-rule system reminder in history"
    );
}

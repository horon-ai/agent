//! A server that numbers its calls from zero in every response, through both
//! turn loops.

use super::super::Agent;
use crate::auth::test_sandbox::AuthTestSandbox;
use crate::message::{ContentBlock, Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::session::Session;
use crate::tool::{Registry, Tool, ToolContext, ToolEffects, ToolOutput};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Two rounds of two interleaved calls, then an answer.
#[derive(Clone, Default)]
struct CountsFromZero(Arc<AtomicUsize>);

#[async_trait]
impl Provider for CountsFromZero {
    fn name(&self) -> &str {
        "counts-from-zero"
    }

    fn model(&self) -> String {
        "fixture".to_string()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }

    async fn complete(
        &self,
        _: &[Message],
        _: &[ToolDefinition],
        _: &str,
        _: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        let round = self.0.fetch_add(1, Ordering::Relaxed);
        let mut events = Vec::new();
        if round < 2 {
            let ids = ["call_0", "call_1"];
            events.extend(ids.map(|id| StreamEvent::ToolUseStart {
                id: id.into(),
                name: "read".into(),
            }));
            events.extend(ids.map(|id| StreamEvent::ToolInputDeltaFor {
                id: id.into(),
                delta: json!({"text": format!("round {round} {id}")}).to_string(),
            }));
            events.extend(ids.map(|id| StreamEvent::ToolUseEndFor { id: id.into() }));
        } else {
            events.push(StreamEvent::TextDelta("done".into()));
        }
        events.push(StreamEvent::MessageEnd {
            stop_reason: Some(if round < 2 { "tool_use" } else { "stop" }.into()),
        });
        Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
    }
}

/// Returns its input, so a result shows which call it answers. It has the name
/// of a tool that every session allows.
struct Echo;

#[async_trait]
impl Tool for Echo {
    fn name(&self) -> &str {
        "read"
    }

    fn description(&self) -> &str {
        "returns its text"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object", "properties": {"text": {"type": "string"}}})
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::read()
    }

    async fn execute(&self, input: Value, _: ToolContext) -> anyhow::Result<ToolOutput> {
        Ok(ToolOutput::new(input["text"].as_str().unwrap_or_default()))
    }
}

/// Every call as its id, its input and its result, in the order they were made.
fn calls(session: &Session) -> Vec<(String, String, String)> {
    let blocks: Vec<&ContentBlock> = session
        .active_context()
        .iter()
        .flat_map(|message| &message.content)
        .collect();
    let result = |call: &str| {
        let found = blocks.iter().find_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id, content, ..
            } if tool_use_id == call => Some(content.clone()),
            _ => None,
        });
        found.expect("a result for every call")
    };
    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, input, .. } => {
                let text = input["text"].as_str().expect("the input").to_string();
                Some((id.clone(), text, result(id.as_str())))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn repeated_ids_do_not_stop_the_second_round() {
    let sandbox = AuthTestSandbox::new().expect("a sandbox");
    std::fs::write(sandbox.root().join("config.toml"), "").expect("the config");
    crate::config::Config::invalidate_cache();
    for streaming in [false, true] {
        let registry = Registry::empty();
        registry
            .register("read".to_string(), Arc::new(Echo) as Arc<dyn Tool>)
            .await;
        let provider: Arc<dyn Provider> = Arc::new(CountsFromZero::default());
        let mut agent =
            Agent::new_with_parent_and_initial_working_dir(provider, registry, None, None, Default::default());
        let ran = if streaming {
            let (events, _seen) = tokio::sync::mpsc::unbounded_channel();
            agent.run_once_streaming_mpsc("go", vec![], None, events).await
        } else {
            agent.run_once_capture("go").await.map(|_| ())
        };
        ran.expect("both rounds and the answer");

        let made = calls(&agent.session);
        let inputs: Vec<&str> = made.iter().map(|(_, input, _)| input.as_str()).collect();
        assert_eq!(
            inputs,
            ["round 0 call_0", "round 0 call_1", "round 1 call_0", "round 1 call_1"]
        );
        for (_, input, result) in &made {
            assert!(result.contains(input.as_str()), "{result} answers {input}");
        }
        assert_eq!(
            (made[0].0.as_str(), made[1].0.as_str()),
            ("call_0", "call_1"),
            "a free id stays"
        );
        let ids: std::collections::HashSet<&String> = made.iter().map(|(id, ..)| id).collect();
        assert_eq!(ids.len(), 4);

        let stored = Session::load(agent.session_id()).expect("the session opens again");
        assert_eq!(calls(&stored), made);
    }
}

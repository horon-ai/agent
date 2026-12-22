use super::*;
use crate::bus::{FileOp, FileTouch};
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::{Registry, Tool, ToolContext, ToolOutput};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Asks for one change, then says it is done. Keeps the text of every request.
#[derive(Clone, Default)]
struct OneChange(Arc<Mutex<Vec<String>>>);

#[async_trait::async_trait]
impl Provider for OneChange {
    async fn complete(
        &self,
        messages: &[Message],
        _: &[ToolDefinition],
        _: &str,
        _: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        let mut requests = self.0.lock().expect("requests");
        requests.push(serde_json::to_string(messages)?);
        let events = if requests.len() == 1 {
            vec![
                StreamEvent::ToolUseStart {
                    id: "change".into(),
                    name: "change".into(),
                },
                StreamEvent::ToolInputDeltaFor {
                    id: "change".into(),
                    delta: "{}".into(),
                },
                StreamEvent::ToolUseEndFor { id: "change".into() },
                StreamEvent::MessageEnd {
                    stop_reason: Some("tool_use".into()),
                },
            ]
        } else {
            vec![
                StreamEvent::TextDelta("done".into()),
                StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".into()),
                },
            ]
        };
        Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
    }

    fn name(&self) -> &str {
        "edit-errors-test"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

/// Leaves an error in its file.
struct Change(PathBuf);

#[async_trait::async_trait]
impl Tool for Change {
    fn name(&self) -> &str {
        "change"
    }

    fn description(&self) -> &str {
        "changes a file"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    async fn execute(&self, _: Value, ctx: ToolContext) -> anyhow::Result<ToolOutput> {
        std::fs::write(&self.0, "wrong one")?;
        edit_diagnostics::publish(FileTouch {
            session_id: ctx.session_id,
            path: self.0.clone(),
            op: FileOp::Edit,
            intent: None,
            summary: None,
            detail: None,
        });
        Ok(ToolOutput::new("changed"))
    }
}

/// The requests of a turn whose only change leaves an error behind.
async fn requests(streaming: bool) -> Vec<String> {
    let folder = tempfile::tempdir().expect("a folder");
    edit_diagnostics::tests::start_server(folder.path()).await;
    let registry = Registry::empty();
    let change = Change(folder.path().join("a.py"));
    registry.register("change".to_string(), Arc::new(change)).await;
    let provider = OneChange::default();
    let mut agent = Agent::new(Arc::new(provider.clone()), registry);
    agent.add_message(
        crate::message::Role::User,
        vec![crate::message::ContentBlock::Text {
            text: "change the file".into(),
            cache_control: None,
        }],
    );
    if streaming {
        let (events, _received) = tokio::sync::mpsc::unbounded_channel();
        agent.run_turn_streaming_mpsc(events).await.expect("the turn");
    } else {
        agent.run_turn(false).await.expect("the turn");
    }
    let requests = provider.0.lock().expect("requests").clone();
    requests
}

#[tokio::test]
async fn a_turn_does_not_end_on_an_error_the_model_has_not_seen() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("a sandbox");
    for streaming in [false, true] {
        let requests = requests(streaming).await;
        let told: Vec<bool> = requests
            .iter()
            .map(|request| request.contains("1:1 wrong one"))
            .collect();
        // The change, then the model wants to end, then it hears of the error
        // once. A quick check is told with the result of the change itself.
        assert!(
            told == [false, false, true] || told == [false, true],
            "streaming {streaming}: {requests:#?}"
        );
    }
}

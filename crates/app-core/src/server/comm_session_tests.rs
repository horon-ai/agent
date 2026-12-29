#![cfg_attr(test, allow(clippy::await_holding_lock))]

use crate::agent::Agent;
use crate::message::{Message, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::Registry;
use anyhow::Result;
use async_trait::async_trait;
use horon_agent_message_types::StreamEvent;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use tokio::sync::{Mutex, RwLock, broadcast, mpsc};
use tokio_stream::wrappers::ReceiverStream;

struct MockProvider;

#[async_trait]
impl Provider for MockProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Err(anyhow::anyhow!("mock provider should not be called"))
    }

    fn name(&self) -> &str {
        "mock"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(MockProvider)
    }
}

/// Provider whose first request is a scripted stream and whose later requests
/// answer with plain text, so one child turn runs exactly one tool round.
///
/// `complete_split`'s default carries the dynamic system prompt on the message
/// list rather than in `system`, so a request is recorded as the static system
/// part followed by the serialized messages.
struct YieldScriptProvider {
    rounds: Arc<std::sync::Mutex<Option<mpsc::Receiver<Result<StreamEvent>>>>>,
    requests: Arc<std::sync::Mutex<Vec<String>>>,
}

#[async_trait]
impl Provider for YieldScriptProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _: &[ToolDefinition],
        system: &str,
        _: Option<&str>,
    ) -> Result<EventStream> {
        // Render text blocks instead of the raw JSON: the JSON escapes quotes,
        // so a literal assertion on `{"data": …}` would never match.
        let mut request = system.to_string();
        for message in messages {
            for block in &message.content {
                if let crate::message::ContentBlock::Text { text, .. } = block {
                    request.push('\n');
                    request.push_str(text);
                }
            }
        }
        self.requests.lock().unwrap().push(request);
        if let Some(rx) = self.rounds.lock().unwrap().take() {
            Ok(Box::pin(ReceiverStream::new(rx)))
        } else {
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(StreamEvent::TextDelta("done".into())),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".into()),
                }),
            ])))
        }
    }

    fn name(&self) -> &str {
        "mock"
    }

    fn model(&self) -> String {
        "mock".to_string()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            rounds: Arc::clone(&self.rounds),
            requests: Arc::clone(&self.requests),
        })
    }
}

#[tokio::test]
async fn schema_spawn_installs_yield_on_the_child_only() {
    let _env = crate::storage::lock_test_env();
    let temp = tempfile::TempDir::new().unwrap();
    let previous = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", temp.path());

    let (tx, rx) = mpsc::channel(64);
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let provider: Arc<dyn Provider> = Arc::new(YieldScriptProvider {
        rounds: Arc::new(std::sync::Mutex::new(Some(rx))),
        requests: Arc::clone(&requests),
    });
    let registry = Registry::new(provider.clone()).await;
    let mut session = crate::session::Session::create_with_id("yield_coord".to_string(), None, None);
    session.model = Some("mock".to_string());
    session.working_dir = Some(temp.path().to_string_lossy().into_owned());
    let agent = Agent::new_with_session(provider.clone(), registry, session, None);
    let sessions = Arc::new(RwLock::new(HashMap::from([(
        "yield_coord".to_string(),
        Arc::new(Mutex::new(agent)),
    )])));
    let state = crate::server::SwarmState::new(HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
    let mcp = Arc::new(crate::mcp::SharedMcpPool::new(crate::mcp::McpConfig::default()));
    let schema = serde_json::json!({
        "type": "object",
        "properties": { "files": { "type": "array", "items": { "type": "string" } } },
        "required": ["files"]
    });

    let child_id = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        super::spawn_swarm_agent(
            "yield_coord",
            "yield-swarm",
            Some(temp.path().to_string_lossy().into_owned()),
            Some("produce files".to_string()),
            Some(crate::config::SwarmSpawnMode::Headless),
            None,
            None,
            Some("structured child".into()),
            super::comm_worktree::Isolation::None,
            super::comm_worktree::IsoApply::Apply,
            super::SpawnExtras {
                output_schema: Some(schema),
                allowed_tools: None,
                disallowed_tools: Vec::new(),
                source_session: None,
                shared_context: None,
            },
            &sessions,
            &Arc::new(RwLock::new(String::new())),
            &provider,
            &state.members,
            &state.swarms_by_id,
            &state.coordinators,
            &state.plans,
            &Arc::new(RwLock::new(VecDeque::new())),
            &Arc::new(AtomicU64::new(0)),
            &broadcast::channel(16).0,
            &mcp,
            &Arc::new(RwLock::new(HashMap::new())),
        ),
    )
    .await
    .expect("the spawn itself must not block")
    .expect("the schema spawn succeeds");

    let child = sessions.read().await.get(&child_id).cloned().unwrap();
    let parent = sessions.read().await.get("yield_coord").cloned().unwrap();

    assert!(
        !parent
            .lock()
            .await
            .registry()
            .tool_names()
            .await
            .iter()
            .any(|name| name == crate::tool::yield_result::YIELD_TOOL),
        "a child-only tool must never reach the coordinator's registry"
    );
    assert!(
        child
            .lock()
            .await
            .registry()
            .tool_names()
            .await
            .iter()
            .any(|name| name == crate::tool::yield_result::YIELD_TOOL),
        "the child carries the yield tool"
    );
    {
        let child_guard = child.lock().await;
        let advertised = child_guard.tool_definitions_for_debug().await;
        assert!(
            advertised
                .iter()
                .any(|definition| definition.name == crate::tool::yield_result::YIELD_TOOL),
            "yield must be advertised to the child, not merely registered"
        );
    }

    // One child turn: the scripted provider asks for `yield`, then answers with
    // the default closing text.
    tx.send(Ok(StreamEvent::ToolUseStart {
        id: "call-yield".into(),
        name: crate::tool::yield_result::YIELD_TOOL.into(),
    }))
    .await
    .unwrap();
    tx.send(Ok(StreamEvent::ToolInputDeltaFor {
        id: "call-yield".into(),
        delta: r#"{"data":{"files":["a"]}}"#.into(),
    }))
    .await
    .unwrap();
    tx.send(Ok(StreamEvent::ToolUseEndFor {
        id: "call-yield".into(),
    }))
    .await
    .unwrap();
    tx.send(Ok(StreamEvent::MessageEnd {
        stop_reason: Some("tool_use".into()),
    }))
    .await
    .unwrap();
    // Close the scripted round: an open channel would leave the turn waiting
    // for more events after MessageEnd instead of finishing the round.
    drop(tx);

    let output = {
        let mut child_guard = child.lock().await;
        tokio::time::timeout(
            std::time::Duration::from_secs(60),
            child_guard.run_once_capture("produce files"),
        )
        .await
        .expect("the child turn finishes")
        .expect("the child turn succeeds")
    };
    assert_eq!(output, "done");

    let first_request = requests.lock().unwrap().first().cloned().unwrap_or_default();
    assert!(
        first_request.contains(crate::tool::yield_result::YIELD_INSTRUCTION),
        "the child is told to call yield: {first_request}"
    );

    crate::tool::yield_result::publish_completion(&child_id, "yield_coord", &output);

    let parent_registry = parent.lock().await.registry();
    let ctx = crate::tool::ToolContext {
        session_id: "yield_coord".to_string(),
        message_id: "yield-read".to_string(),
        tool_call_id: "yield-read".to_string(),
        working_dir: Some(temp.path().to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::Direct,
    };
    let projected = parent_registry
        .execute(
            "read",
            serde_json::json!({"intent": "qa", "file_path": format!("agent://{child_id}/files/0")}),
            ctx,
        )
        .await
        .expect("the structured field is readable by the coordinator");
    assert_eq!(projected.output, "a");

    if let Some(previous) = previous {
        crate::env::set_var("HORON_HOME", previous);
    } else {
        crate::env::remove_var("HORON_HOME");
    }
}

#[path = "comm_session_tests/spawn_extras.rs"]
mod spawn_extras;

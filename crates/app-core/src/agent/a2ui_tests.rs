//! Behavioral acceptance tests for capability-gated A2UI v1.0 turns.

use super::*;
use crate::message::{ContentBlock, Message, Role, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::Registry;
use async_trait::async_trait;
use horon_agent_tool_types::a2ui::A2uiSessionCapabilities;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::mpsc as tokio_mpsc;

struct IsolatedHome {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl IsolatedHome {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("isolated agent home");
        crate::storage::create_store_dir(&home.path().join("sessions"), false).expect("create sessions dir");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::Config::invalidate_cache();
        Self { _home: home, previous }
    }
}

impl Drop for IsolatedHome {
    fn drop(&mut self) {
        match &self.previous {
            Some(home) => crate::env::set_var("HORON_HOME", home),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

#[derive(Clone, Default)]
struct ScriptedA2uiProvider {
    streams: Arc<StdMutex<VecDeque<Vec<Result<StreamEvent>>>>>,
    requests: Arc<StdMutex<Vec<Vec<Message>>>>,
    calls: Arc<AtomicUsize>,
}

impl ScriptedA2uiProvider {
    fn push_stream(&self, events: Vec<StreamEvent>) {
        self.streams
            .lock()
            .expect("streams lock")
            .push_back(events.into_iter().map(Ok).collect());
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Provider for ScriptedA2uiProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().expect("requests lock").push(messages.to_vec());
        let events = self
            .streams
            .lock()
            .expect("streams lock")
            .pop_front()
            .expect("unexpected extra provider round");
        Ok(Box::pin(futures::stream::iter(events)))
    }

    async fn complete_split(
        &self,
        messages: &[Message],
        tools: &[ToolDefinition],
        static_system: &str,
        _dynamic_system: &str,
        resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        self.complete(messages, tools, static_system, resume_session_id).await
    }

    fn name(&self) -> &str {
        "a2ui-scripted-test"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

fn user_message(text: &str) -> (Role, Vec<ContentBlock>) {
    (
        Role::User,
        vec![ContentBlock::Text {
            text: text.to_string(),
            cache_control: None,
        }],
    )
}

#[tokio::test]
async fn a2ui_streaming_turn_emits_envelopes_before_tool_done_and_finishes_in_one_round() {
    let _guard = crate::storage::lock_test_env();
    let _home = IsolatedHome::new();
    let provider = Arc::new(ScriptedA2uiProvider::default());
    let create_env = json!({
        "version": "1.0",
        "createSurface": {
            "surfaceId": "card-1",
            "catalogId": horon_agent_tool_types::a2ui::A2UI_BASIC_CATALOG_V1_0
        }
    });
    let update_env = json!({
        "version": "1.0",
        "updateComponents": {
            "surfaceId": "card-1",
            "components": [
                {"id": "root", "component": "Text", "text": "Build healthy"}
            ]
        }
    });
    let part1 = format!(r#"{{"envelopes":[{create_env},"#);
    let part2 = format!(r#"{update_env}],"fallback_text":"Status card"}}"#);
    provider.push_stream(vec![
        StreamEvent::ToolUseStart {
            id: "call_a2ui_1".to_string(),
            name: crate::tool::A2UI_TOOL.to_string(),
        },
        StreamEvent::ToolInputDeltaFor {
            id: "call_a2ui_1".to_string(),
            delta: part1,
        },
        StreamEvent::ToolInputDeltaFor {
            id: "call_a2ui_1".to_string(),
            delta: part2,
        },
        StreamEvent::ToolUseEndFor {
            id: "call_a2ui_1".to_string(),
        },
        StreamEvent::MessageEnd {
            stop_reason: Some("tool_use".to_string()),
        },
    ]);

    let registry = Registry::new(provider.clone()).await;
    // The normal core profile is an allow-list without the negotiated tool.
    let mut agent = Agent::new_with_session(
        provider.clone(),
        registry,
        Session::create_with_id(crate::id::new_id("a2ui_restricted"), None, None),
        Some(["read".to_owned()].into()),
    );
    agent
        .set_a2ui_capabilities(Some(A2uiSessionCapabilities::default()))
        .await;
    let (role, blocks) = user_message("Show build status card");
    agent.add_message(role, blocks);

    let (tx, mut rx) = tokio_mpsc::unbounded_channel();
    agent.run_turn_streaming_mpsc(tx).await.expect("a2ui turn succeeds");
    assert_eq!(provider.call_count(), 1, "final_response defaults to single round");

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    let env0_pos = events
        .iter()
        .position(|e| matches!(e, ServerEvent::A2uiEnvelope { sequence: 0, .. }))
        .expect("sequence 0 envelope emitted");
    let env1_pos = events
        .iter()
        .position(|e| matches!(e, ServerEvent::A2uiEnvelope { sequence: 1, .. }))
        .expect("sequence 1 envelope emitted");
    let done_pos = events
        .iter()
        .position(|e| matches!(e, ServerEvent::ToolDone { name, error: None, .. } if name == crate::tool::A2UI_TOOL))
        .expect("a2ui ToolDone emitted");
    assert!(env0_pos < env1_pos && env1_pos < done_pos);

    let session = Session::load(agent.session_id()).expect("persisted session loads");
    let has_a2ui_block = session.visible_conversation_messages().into_iter().any(|m| {
        m.role == Role::Assistant
            && m.content.iter().any(|b| {
                matches!(
                    b,
                    ContentBlock::A2ui { envelopes, fallback_text }
                        if envelopes.len() == 2 && fallback_text.as_deref() == Some("Status card")
                )
            })
    });
    assert!(has_a2ui_block, "assistant message persists ContentBlock::A2ui");
}

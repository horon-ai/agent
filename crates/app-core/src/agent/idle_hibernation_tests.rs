//! Hibernation releases the derived caches and nothing else.
//!
//! Every test here has the same contract as the module: the provider
//! projection and the tool index go, the canonical transcript, frozen prompt
//! surface, undo state and the event log stay byte-identical.

use super::*;
use crate::provider::{EventStream, Provider};
use crate::tool::Registry;
use std::ffi::OsString;
use std::sync::Arc;

/// A private home for the tests that persist a session, restored on drop.
struct TestHome {
    _lock: std::sync::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    previous_home: Option<OsString>,
}

impl TestHome {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let dir = tempfile::tempdir().expect("temp home");
        let previous_home = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        crate::storage::create_store_dir(&dir.path().join("sessions"), true).expect("create sessions dir");
        crate::config::Config::invalidate_cache();
        Self {
            _lock: lock,
            _dir: dir,
            previous_home,
        }
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        match self.previous_home.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

/// One assistant tool call plus its user-side result, the shape repair scans.
fn paired_tool_history(agent: &mut Agent, tool_id: &str, payload: String) {
    agent.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: tool_id.to_string(),
            name: "read".to_string(),
            input: serde_json::json!({"file_path": "test.txt"}),
            thought_signature: None,
        }],
    );
    agent.add_message(
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: tool_id.to_string(),
            content: payload,
            is_error: None,
            verdict: None,
        }],
    );
}

/// Test 4: the next turn sends the original tool pair exactly once, with the
/// retained result text and no placeholder.
#[tokio::test]
async fn idle_hibernation_next_turn_sends_original_tool_pairs_without_duplicates() {
    #[derive(Clone)]
    struct CaptureProvider(Arc<std::sync::Mutex<Vec<Vec<Message>>>>);

    #[async_trait::async_trait]
    impl Provider for CaptureProvider {
        async fn complete(
            &self,
            messages: &[Message],
            _: &[ToolDefinition],
            _: &str,
            _: Option<&str>,
        ) -> Result<EventStream> {
            self.0.lock().unwrap().push(messages.to_vec());
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(StreamEvent::TextDelta("awake".to_string())),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".to_string()),
                }),
            ])))
        }

        fn name(&self) -> &str {
            "capture-idle-test"
        }

        fn fork(&self) -> Arc<dyn Provider> {
            Arc::new(self.clone())
        }
    }

    let _home = TestHome::new();
    let calls: Arc<std::sync::Mutex<Vec<Vec<Message>>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let provider: Arc<dyn Provider> = Arc::new(CaptureProvider(Arc::clone(&calls)));
    let mut agent = Agent::new_with_session(
        provider,
        Registry::empty(),
        Session::create_with_id(id::new_id("session_idle_turn"), None, None),
        None,
    );
    agent.memory_enabled = false;
    paired_tool_history(&mut agent, "pre_hibernation_tool", "retained exact result".to_string());
    assert_eq!(agent.repair_missing_tool_outputs(), 0);
    agent.session.messages_for_provider();
    assert!(agent.hibernate_idle_caches().is_some());

    assert_eq!(agent.run_once_capture("wake now").await.unwrap(), "awake");
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    let blocks: Vec<_> = calls[0].iter().flat_map(|message| &message.content).collect();
    assert_eq!(
        blocks
            .iter()
            .filter(|block| matches!(block, ContentBlock::ToolUse { id, .. } if id == "pre_hibernation_tool"))
            .count(),
        1,
        "the original tool call appears once"
    );
    assert_eq!(
        blocks
            .iter()
            .filter(|block| matches!(block, ContentBlock::ToolResult { tool_use_id, .. } if tool_use_id == "pre_hibernation_tool"))
            .count(),
        1,
        "the original tool result appears once, not twice"
    );
    assert!(blocks.iter().any(
        |block| matches!(block, ContentBlock::ToolResult { tool_use_id, content, .. } if tool_use_id == "pre_hibernation_tool" && content.contains("retained exact result"))
    ));
    assert!(
        !blocks.iter().any(
            |block| matches!(block, ContentBlock::ToolResult { content, .. } if content == TOOL_OUTPUT_MISSING_TEXT)
        )
    );
}

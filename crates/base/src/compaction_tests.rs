use super::*;
use crate::provider::{EventStream, Provider};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct MockSummaryProvider;

#[async_trait::async_trait]
impl Provider for MockSummaryProvider {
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
        "mock-summary"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(MockSummaryProvider)
    }

    async fn complete_simple(&self, prompt: &str, _system: &str) -> Result<String> {
        Ok(serde_json::json!({
            "goal": "continue the work",
            "done": [format!("summarized {} chars", prompt.len())],
            "next_action": "continue"
        })
        .to_string())
    }

    async fn complete_simple_with_usage(
        &self,
        prompt: &str,
        system: &str,
    ) -> Result<(String, horon_agent_provider_core::SimpleCompletionUsage)> {
        Ok((
            self.complete_simple(prompt, system).await?,
            horon_agent_provider_core::SimpleCompletionUsage::default(),
        ))
    }
}

/// Window used by the compaction-behaviour tests that used to pass a tiny
/// budget.
///
/// These tests use a realistic 200k window: the trigger is 170_000 tokens and
/// the verbatim recent tail is 20_000 tokens.
const POLICY_TEST_WINDOW: usize = 200_000;
/// 4_000 chars is ~823 tokens, so 24 messages fill the 20_000-token recent tail.
const POLICY_MESSAGE_CHARS: usize = 4_000;

fn make_text_message(role: Role, text: &str) -> Message {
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

#[tokio::test]
async fn test_force_compact_applies_summary() {
    let _lock = crate::storage::lock_test_env();
    let mut manager = CompactionManager::new().with_budget(POLICY_TEST_WINDOW);
    let messages = policy_messages(40, POLICY_MESSAGE_CHARS);
    for _ in &messages {
        manager.notify_message_added();
    }

    let provider: Arc<dyn Provider> = Arc::new(MockSummaryProvider);
    manager
        .force_compact_with(&messages, provider)
        .expect("manual compaction should start");

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        manager.check_and_apply_compaction();
        if manager.stats().has_summary {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    assert!(
        manager.stats().has_summary,
        "summary should be applied after compaction task completes"
    );

    // After compaction, compacted_count should be > 0
    assert!(manager.compacted_count > 0);

    let msgs = manager.messages_for_api_with(&messages);
    assert!(msgs.len() < messages.len());
    let first = msgs.first().expect("summary message missing");
    assert_eq!(first.role, Role::User);
    match &first.content[0] {
        ContentBlock::Text { text, .. } => {
            assert!(text.contains("Previous Conversation Summary"));
        }
        _ => panic!("expected text summary block"),
    }
}

// ── ensure_context_fits tests ──────────────────────────────

/// Regression: a hard compact that runs while a background (reactive)
/// compaction is in flight must abort the background task and discard its
/// stale `pending_cutoff`. Otherwise, when the background task completes,
/// `check_and_apply_compaction_with` adds the stale cutoff on top of the
/// already-advanced `compacted_count`, double-compacting and wiping out all
/// live messages (observed as "kept 0 recent messages").
#[tokio::test]
async fn test_hard_compact_aborts_inflight_background_compaction() {
    let _lock = crate::storage::lock_test_env();
    let mut manager = CompactionManager::new().with_budget(POLICY_TEST_WINDOW);
    let messages = policy_messages(30, POLICY_MESSAGE_CHARS);
    for _ in &messages {
        manager.notify_message_added();
    }

    // Start a background reactive compaction (85% usage, below critical).
    manager.update_observed_input_tokens(175_000);
    let provider: Arc<dyn Provider> = Arc::new(MockSummaryProvider);
    manager.maybe_start_compaction_with(&messages, provider);
    assert!(manager.is_compacting(), "background compaction should be in flight");
    let inflight_cutoff = manager.pending_cutoff;
    assert!(inflight_cutoff > 0, "background task should have a cutoff");

    // Now pressure spikes to critical and we hard-compact synchronously while
    // the background task is still pending.
    let dropped = manager
        .hard_compact_with(&messages)
        .expect("hard compact should succeed");
    assert!(dropped > 0);

    // The in-flight background compaction must have been aborted/discarded.
    assert!(
        !manager.is_compacting(),
        "hard compact must abort the in-flight background compaction"
    );
    assert_eq!(manager.pending_cutoff, 0, "stale pending_cutoff must be reset");

    let compacted_after_hard = manager.compacted_count;

    // Simulate the (now-aborted) background task completion path. With the fix
    // there is no pending task, so this is a no-op and must NOT advance
    // compacted_count again.
    manager.check_and_apply_compaction_with(&messages);
    assert_eq!(
        manager.compacted_count, compacted_after_hard,
        "completing after abort must not double-advance compacted_count"
    );

    // Live messages must survive: active_messages_count stays positive.
    assert!(
        manager.active_messages_count() > 0,
        "must keep recent messages live, not wipe everything to 0"
    );
    let active = manager.active_messages(&messages);
    assert!(
        !active.is_empty(),
        "active message slice must not be empty after hard compact"
    );
}

#[tokio::test]
async fn test_guard_at_100_percent_drops_messages() {
    let _lock = crate::storage::lock_test_env();
    let mut manager = CompactionManager::new().with_budget(POLICY_TEST_WINDOW);
    let messages = policy_messages(30, POLICY_MESSAGE_CHARS);
    for _ in &messages {
        manager.notify_message_added();
    }
    // Over 100% — simulates the exact bug scenario
    manager.update_observed_input_tokens(210_000);

    let provider: Arc<dyn Provider> = Arc::new(MockSummaryProvider);
    let action = manager.ensure_context_fits(&messages, provider);
    assert!(
        matches!(action, CompactionAction::HardCompacted(_)),
        "MUST hard-compact when over 100%"
    );

    let api_messages = manager.messages_for_api_with(&messages);
    assert!(
        api_messages.len() < messages.len(),
        "API messages should be fewer after hard compact"
    );
    // First message should be the emergency summary
    match &api_messages[0].content[0] {
        ContentBlock::Text { text, .. } => {
            assert!(text.contains("Previous Conversation Summary"));
            assert!(text.contains("Emergency compaction"));
        }
        _ => panic!("expected text summary block"),
    }
}

// ── hard_compact_with edge cases ────────────────────────────────

// ── safe_compaction_cutoff: tool call/result pair integrity ─────────

#[test]
fn test_safe_cutoff_preserves_tool_pairs() {
    // Messages: [user, assistant(tool_use), user(tool_result), assistant, user]
    // If cutoff tries to split between tool_use and tool_result, it should back up
    let messages = vec![
        make_text_message(Role::User, "do something"),
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "tool_1".to_string(),
                name: "bash".to_string(),
                input: serde_json::json!({"command": "ls"}),
                thought_signature: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        },
        Message {
            role: Role::User,
            content: vec![ContentBlock::tool_result("tool_1", "file1.txt\nfile2.txt", Some(false))],
            timestamp: None,
            tool_duration_ms: None,
        },
        make_text_message(Role::Assistant, "I see the files"),
        make_text_message(Role::User, "thanks"),
    ];

    // Try to cut between tool_use (index 1) and tool_result (index 2)
    let cutoff = safe_compaction_cutoff(&messages, 2);
    // Should move back to include the tool_use at index 1
    assert!(
        cutoff <= 1,
        "cutoff should back up to include tool_use (got {})",
        cutoff
    );
}

// ── emergency_truncate_with ─────────────────────────────────────

// ── Double compaction ───────────────────────────────────────────

// ── messages_for_api_with after compaction ──────────────────────

#[test]
fn test_persisted_state_round_trip_preserves_compacted_view() {
    let mut manager = CompactionManager::new().with_budget(500);
    let mut messages = Vec::new();
    for i in 0..20 {
        messages.push(make_text_message(Role::User, &format!("turn {} {}", i, "x".repeat(40))));
        manager.notify_message_added();
    }
    manager.update_observed_input_tokens(490);
    manager
        .hard_compact_with(&messages)
        .expect("should compact before persisting");

    let persisted = manager
        .persisted_state()
        .expect("compaction state should be exportable");
    let expected = manager.messages_for_api_with(&messages);

    let mut restored = CompactionManager::new().with_budget(500);
    restored.restore_persisted_state(&persisted, messages.len());
    let restored_msgs = restored.messages_for_api_with(&messages);

    assert_eq!(restored.compacted_count, persisted.compacted_count);
    assert_eq!(restored_msgs.len(), expected.len());
    match &restored_msgs[0].content[0] {
        ContentBlock::Text { text, .. } => {
            assert!(text.contains("Previous Conversation Summary"));
            assert!(text.contains("Emergency compaction"));
        }
        _ => panic!("expected restored summary block"),
    }
}

// ── context_usage accuracy ──────────────────────────────────────

// ── Task 11: token-budget and compaction-ownership policy ─────────────────

fn policy_messages(count: usize, chars: usize) -> Vec<Message> {
    (0..count)
        .map(|_| make_text_message(Role::User, &"x".repeat(chars)))
        .collect()
}

// ── [OI] native compaction window compatibility (D9) ────────────────────────

fn native_window_state(
    route: crate::session::StoredNativeRoute,
    compacted_count: usize,
) -> crate::session::StoredCompactionState {
    let window = vec![
        serde_json::json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": "retained" }],
        }),
        serde_json::json!({ "type": "compaction", "encrypted_content": "enc_window" }),
    ];
    crate::session::StoredCompactionState {
        summary_text: String::new(),
        openai_encrypted_content: Some("enc_window".to_string()),
        native_window: window,
        native_route: Some(Box::new(route)),
        covers_up_to_turn: compacted_count,
        original_turn_count: compacted_count,
        compacted_count,
        structured: None,
    }
}

#[test]
fn native_window_from_another_route_does_not_advance_the_boundary() {
    let _lock = crate::storage::lock_test_env();
    let mut manager = CompactionManager::new().with_budget(200_000);
    let messages: Vec<Message> = (0..4)
        .map(|index| make_text_message(Role::User, &format!("message {index}")))
        .collect();
    let state = native_window_state(
        crate::session::StoredNativeRoute {
            provider: "openai".to_string(),
            model: "gpt-old".to_string(),
            route: Some("openai-api".to_string()),
        },
        2,
    );
    manager.restore_persisted_state_with(&state, &messages);
    manager.observe_route_identity_with_route("openai", "gpt-new", Some("openai-api"));

    assert!(
        manager.discard_foreign_openai_native_compaction(),
        "a window produced on another model must be discarded"
    );
    assert_eq!(
        manager.compacted_count(),
        0,
        "the boundary must not stay advanced over an unreplayable window"
    );
    let for_api = manager.messages_for_api_with(&messages);
    assert!(
        for_api.iter().all(|message| message
            .content
            .iter()
            .all(|block| { !matches!(block, ContentBlock::OpenAICompaction { .. }) })),
        "a foreign window must never be replayed"
    );
    assert!(
        for_api
            .iter()
            .any(|message| message.content.iter().any(|block| matches!(
                block,
                ContentBlock::Text { text, .. } if text.contains("message 0")
            ))),
        "the originals must become active again"
    );
}

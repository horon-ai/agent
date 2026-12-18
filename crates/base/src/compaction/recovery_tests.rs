use super::*;
use serde_json::json;
const WINDOW: usize = 200_000;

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

fn tool_call(id: &str, path: &str) -> Message {
    Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: id.to_string(),
            name: "read".to_string(),
            input: json!({"path": path}),
            thought_signature: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn tool_result(id: &str, body: &str) -> Message {
    Message {
        role: Role::User,
        content: vec![ContentBlock::ToolResult {
            tool_use_id: id.to_string(),
            content: body.to_string(),
            is_error: None,
            verdict: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn seeded_manager(messages: &[Message]) -> CompactionManager {
    let mut manager = CompactionManager::new().with_budget(WINDOW);
    for _ in messages {
        manager.notify_message_added();
    }
    manager
}

fn summary_state(summary_text: &str, compacted_count: usize) -> crate::session::StoredCompactionState {
    crate::session::StoredCompactionState {
        summary_text: summary_text.to_string(),
        openai_encrypted_content: None,
        native_route: None,
        native_window: Vec::new(),
        covers_up_to_turn: compacted_count,
        original_turn_count: compacted_count,
        compacted_count,
        structured: None,
    }
}

#[test]
fn compaction_recovery_restoration_manifest_survives_restart() {
    let _lock = crate::storage::lock_test_env();
    let mut messages = vec![
        tool_call("call-1", "crates/base/src/compaction/mod.rs"),
        tool_result("call-1", "file body one"),
        tool_call("call-2", "crates/base/src/compaction/recovery.rs"),
        tool_result("call-2", "file body two"),
        text_message(Role::User, "resume the compaction work"),
    ];
    messages.push(text_message(Role::Assistant, "continuing"));
    let mut manager = seeded_manager(&messages);
    manager.restore_persisted_state_with(&summary_state("## Goal\nfinish task 14", 0), &messages);

    let outcome = manager.recover_failed_summary_with(&messages, "summary provider failed");
    let report = outcome.report().cloned().expect("the fallback fits");
    assert!(report.tail_tokens <= report.budget_tokens);
    let manifest = manager.active_restoration().cloned().expect("restoration captured");
    assert!(!manifest.entries.is_empty());
    assert!(manifest.entries.len() <= summary::MAX_RESTORATION_ENTRIES);
    let window_budget = (WINDOW as f64 * 0.15) as u64;
    assert!(manifest.total_bytes <= summary::MAX_RESTORATION_BYTES);
    assert!(manifest.total_bytes <= window_budget);
    for entry in &manifest.entries {
        assert!(
            entry.kind == "file" || entry.kind == "skill" || entry.kind == "task",
            "unexpected restoration kind {}",
            entry.kind
        );
        assert!(
            !entry.path.contains("file body"),
            "the manifest carries paths, never file bodies"
        );
    }
    assert!(
        manifest
            .entries
            .iter()
            .any(|entry| entry.kind == "task" && entry.path == "task:newest_user"),
        "the newest user instruction is persisted as a task reminder"
    );

    let state = manager.persisted_state().expect("persisted state");
    let encoded = serde_json::to_string(&state).expect("serialize");
    let decoded: crate::session::StoredCompactionState = serde_json::from_str(&encoded).expect("deserialize");

    let mut restarted = CompactionManager::new().with_budget(WINDOW);
    restarted.restore_persisted_state_with(&decoded, &messages);
    assert!(restarted.is_lossy_summary());
    assert_eq!(restarted.active_restoration(), manager.active_restoration());
    assert_eq!(
        restarted.compacted_count(),
        manager.compacted_count(),
        "the boundary survives the restart"
    );
    assert_eq!(
        restarted.messages_for_api_with(&messages).len(),
        manager.messages_for_api_with(&messages).len()
    );
}

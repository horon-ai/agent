use super::*;
use horon_agent_compaction_core::{effective_reserve_tokens, resolve_threshold_tokens};

#[test]
fn the_default_budget_reserves_fifteen_percent_and_stops_at_the_ceiling() {
    let _lock = crate::storage::lock_test_env();
    let manager = CompactionManager::new().with_budget(200_000);
    let budget = manager.context_budget().expect("a 200k window fits");
    assert_eq!(budget.reserve, 30_000);
    assert_eq!(budget.threshold_tokens, 170_000);
    assert_eq!(budget.recent_tokens, 20_000);

    let manager = CompactionManager::new().with_budget(1_000_000);
    let budget = manager.context_budget().expect("a 1M window fits");
    assert_eq!(budget.reserve, 150_000);
    assert_eq!(budget.threshold_tokens, 690_000);
}

#[test]
fn a_defaulted_reserve_recovers_on_a_small_window_but_an_explicit_one_wins() {
    assert_eq!(resolve_budget_reserve_tokens(None, 18_000), 2_700);
    assert_eq!(resolve_budget_reserve_tokens(Some(16_384), 18_000), 16_384);
    assert_eq!(effective_reserve_tokens(Some(1_024), 32_000), 4_800);
}

#[test]
fn fixed_and_percent_triggers_outrank_the_default() {
    let window = 200_000;
    let reserve = resolve_budget_reserve_tokens(None, window);
    let fixed = ContextBudgetSettings {
        threshold_tokens: Some(100_000),
        ..Default::default()
    };
    assert_eq!(resolve_threshold_tokens(window, reserve, fixed), 100_000);
    let percent = ContextBudgetSettings {
        threshold_percent: Some(80.0),
        ..Default::default()
    };
    assert_eq!(resolve_threshold_tokens(window, reserve, percent), 160_000);
    let above_window = ContextBudgetSettings {
        threshold_tokens: Some(250_000),
        ..Default::default()
    };
    assert_eq!(resolve_threshold_tokens(window, reserve, above_window), 170_000);
}

#[test]
fn provider_usage_carries_the_tail_appended_after_the_report() {
    assert_eq!(observed_context_tokens(100_000, Some(100_000), 110_000), 110_000);
    assert_eq!(observed_context_tokens(100_000, Some(120_000), 110_000), 100_000);
    assert_eq!(observed_context_tokens(100_000, None, 110_000), 100_000);
}

#[test]
fn compaction_keeps_the_last_instruction_when_tool_results_and_reminders_follow_it() {
    let _lock = crate::storage::lock_test_env();
    let mut manager = CompactionManager::new().with_budget(8_000);
    let mut messages = vec![
        Message::user("old"),
        Message::assistant_text("answered"),
        Message::user("keep this instruction"),
        Message::user("<system-reminder>time</system-reminder>"),
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "call".into(),
                name: "read".into(),
                input: serde_json::json!({}),
                thought_signature: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        },
        Message::tool_result("call", &"x".repeat(40_000), false),
    ];
    messages.push(Message::assistant_text("working"));
    assert_eq!(manager.recent_cutoff(&messages), 2);
    assert_eq!(manager.hard_compact_with(&messages).unwrap(), 2);
    let active = manager.messages_for_api_with(&messages);
    assert!(
        active.iter().any(
            |message| matches!(&message.content[0], ContentBlock::Text {text,..} if text == "keep this instruction")
        )
    );
}
#[test]
fn the_recent_cutoff_keeps_a_tool_group_whole() {
    let _lock = crate::storage::lock_test_env();
    let tool_call = |id: &str| Message {
        role: Role::Assistant,
        content: vec![ContentBlock::ToolUse {
            id: id.into(),
            name: "read".into(),
            input: serde_json::json!({"path": "src/lib.rs"}),
            thought_signature: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    };
    let tool_result = |id: &str| Message {
        role: Role::User,
        content: vec![ContentBlock::tool_result(id, &"y".repeat(12_000), None)],
        timestamp: None,
        tool_duration_ms: None,
    };
    let mut messages = vec![Message::user("start")];
    for index in 0..3 {
        let id = format!("call_{index}");
        messages.push(tool_call(&id));
        messages.push(tool_result(&id));
    }
    messages.push(Message::user("continue"));

    let manager = CompactionManager::new().with_budget(24_000);
    let cutoff = manager.recent_cutoff(&messages);
    assert_eq!(cutoff, 5);
    assert!(matches!(messages[cutoff].content[0], ContentBlock::ToolUse { .. }));
}

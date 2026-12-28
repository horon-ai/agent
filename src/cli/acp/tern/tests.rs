use super::*;
use crate::protocol::{NotificationType, ServerEvent};
use std::fs;

fn roundtrip_card(name: &str, raw_input: Value, output: &str) -> (Value, Value) {
    let mut state = TernSessionState::new("s1".to_owned(), None);
    let mut start = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "c1",
        "name": name,
        "rawInput": raw_input,
    });
    state.adapt_session_update(&mut start, Some(Path::new("/project")), false, false, false);
    let mut end = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "c1",
        "status": "completed",
        "rawOutput": { "output": output },
        "content": [{ "type": "content", "content": { "type": "text", "text": output } }],
    });
    state.adapt_session_update(&mut end, Some(Path::new("/project")), false, false, false);
    (start, end)
}

#[test]
fn adapts_read_ls_agentgrep_web_search_ask_and_verdict_cards() {
    let (start, end) = roundtrip_card(
        "read",
        json!({"offset": 6, "limit": 2}),
        "    7#123a:가\n    8#----:  b\n",
    );
    assert_eq!(start["rawInput"]["StartLine"], 7);
    assert_eq!(start["rawInput"]["EndLine"], 8);
    assert_eq!(end["content"][0]["content"]["text"], "7\t가\n8\t  b\n");

    // Non-hashline Korean text starting with `<digits>#<multibyte>` must not panic or rewrite.
    let (_, kr_end) = roundtrip_card("read", json!({}), "1#한글입니다:첫줄\n2#두번째\n");
    assert_eq!(kr_end["content"][0]["content"]["text"], "1#한글입니다:첫줄\n2#두번째\n");

    let (_, end) = roundtrip_card("ls", json!({}), "/root/\n  src/\n    a b.rs\n\n1 files, 1 directories");
    assert_eq!(end["content"][0]["content"]["text"], "- /root/\n  - src/\n    - a b.rs");

    let (start, end) = roundtrip_card(
        "agentgrep",
        json!({"query": "needle"}),
        "query: needle\nmatches: 1 in 1 files\n\nsrc/lib.rs\n  symbols: 1 total\n    - foo\n      - @ 4 needle",
    );
    assert_eq!(start["name"], "grep");
    assert_eq!(start["rawInput"]["output_mode"], "content");
    assert_eq!(end["content"][0]["content"]["text"], "src/lib.rs:4:needle");

    let (_, end) = roundtrip_card(
        "agentgrep",
        json!({"mode": "locate", "path": "/project"}),
        "locate: read\n1. lib.rs:21-27  score 0.68  matched: read\n",
    );
    assert_eq!(end["locations"], json!([{"path": "/project/lib.rs", "line": 21}]));

    let (_, end) = roundtrip_card(
        "web_search",
        json!({"query": "docs"}),
        "Search results\n\n1. **Manual**\n   https://example.org/\n   Summary\n",
    );
    assert_eq!(
        end["_meta"]["claudeCode"]["toolResponse"]["results"][1]["content"],
        json!([{"title": "Manual", "url": "https://example.org/"}])
    );

    let (start, end) = roundtrip_card(
        "ask",
        json!({"questions": [{"question": "Pick", "multi": true}]}),
        "Answered 1 question(s).\n- q1: Pick -> yes\nEvery choice above was selected by the person answering.",
    );
    assert_eq!(start["rawInput"]["questions"][0]["multiSelect"], true);
    assert_eq!(end["rawInput"]["answers"], json!({"Pick": "yes"}));
}

#[test]
fn folds_plan_only_into_single_active_todo_and_promotes_prompt_usage() {
    let mut state = TernSessionState::new("s1".to_owned(), None);
    let mut todo_start = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "todo-1",
        "name": "todo",
    });
    state.adapt_session_update(&mut todo_start, None, false, false, false);

    let mut plan = json!({
        "sessionUpdate": "plan",
        "entries": [{"content": "verify", "status": "in_progress"}],
    });
    state.adapt_session_update(&mut plan, None, false, false, false);
    assert_eq!(plan["sessionUpdate"], "tool_call_update");
    assert_eq!(plan["toolCallId"], "todo-1");
    assert_eq!(plan["rawInput"]["todos"][0]["content"], "verify");

    let mut prompt_res = json!({
        "stopReason": "end_turn",
        "_meta": { "horon-agent": { "usage": { "totalTokens": 72, "inputTokens": 60, "outputTokens": 12 } } }
    });
    adapt_prompt_response(&mut prompt_res);
    assert_eq!(prompt_res["usage"]["totalTokens"], 72);
}

#[test]
fn live_translator_emits_subagent_events_from_background_task_transcript_and_completion() {
    let mut state = TernSessionState::new("parent".to_owned(), None);
    let mut task_call = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "t1",
        "name": "task",
        "rawInput": {"tasks": [{"name": "Reader", "task": "inspect sample.rs"}]},
    });
    assert!(
        state
            .adapt_session_update(&mut task_call, None, true, true, false)
            .is_empty()
    );

    let (consumed, updates) = state.on_server_event(
        &ServerEvent::Notification {
            from_session: "background_task".to_owned(),
            from_name: Some("Reader".to_owned()),
            notification_type: NotificationType::Message {
                scope: Some("task_transcript".to_owned()),
                tldr: Some("job1".to_owned()),
            },
            message: "First line\n".to_owned(),
        },
        true,
        false,
    );
    assert!(consumed);
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].1["sessionUpdate"], "subagent_spawned");
    assert_eq!(updates[0].1["prompt"], "inspect sample.rs");
    assert_eq!(updates[1].0, "parent/task/job1");
    assert_eq!(updates[1].1["content"]["text"], "First line\n");

    let mut task_done = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "t1",
        "status": "completed",
        "rawOutput": {"output": "{\"tasks\":[{\"task_id\":\"job1\",\"name\":\"task: Reader\",\"status\":\"completed\",\"result\":\"First line\\nSecond\"}]}"},
    });
    let followups = state.adapt_session_update(&mut task_done, None, true, true, false);
    assert_eq!(followups.len(), 2);
    assert_eq!(followups[0].0, "parent/task/job1");
    assert_eq!(followups[0].1["content"]["text"], "Second");
    assert_eq!(followups[1].1["sessionUpdate"], "subagent_state_update");
    assert_eq!(followups[1].1["state"], "completed");
}

#[test]
fn spend_tracker_resolves_configured_profile_name_for_openai_compatible_wire() {
    let temp = tempfile::tempdir().expect("tempdir");
    let cache = temp.path().join("cache");
    fs::create_dir_all(&cache).expect("cache dir");
    fs::write(
        cache.join("models_dev_pricing.json"),
        r#"{"providers":{"local-test":{"test-b":{"input_usd_per_mtok":100,"output_usd_per_mtok":500}}}}"#,
    )
    .expect("pricing");

    let mut state = TernSessionState::new("s1".to_owned(), Some(temp.path().to_path_buf()));
    let cost = state
        .record_tokens(
            "openai-compatible",
            Some("local-test"),
            "test-b",
            TokenCounts {
                input: 60,
                output: 12,
                cache_read: None,
                cache_creation: None,
            },
        )
        .expect("priced cost");
    assert_eq!(cost["currency"], "USD");
    let amount = cost["amount"].as_f64().expect("amount");
    assert!((amount - 0.012).abs() < 1e-9, "unexpected amount: {amount}");
}

#[test]
fn live_translator_emits_generated_image_preview_on_tool_call_update() {
    let temp = tempfile::tempdir().expect("tempdir");
    let gen_dir = temp.path().join("generated-images");
    fs::create_dir_all(&gen_dir).expect("generated-images dir");
    let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR";
    let file = gen_dir.join("image-123456-1.png");
    fs::write(&file, png).expect("png");

    let mut state = TernSessionState::new("s1".to_owned(), Some(temp.path().to_path_buf()));
    let mut start = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "img-1",
        "name": "generate_image",
        "rawInput": { "prompt": "blue square" },
    });
    assert!(
        state
            .adapt_session_update(&mut start, None, true, true, false)
            .is_empty()
    );

    let output = format!(
        "Generated 1 image with test-image at 1024x1024.\n- `{}` ({} bytes, image/png)\n",
        file.display(),
        png.len()
    );
    let mut done = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "img-1",
        "status": "completed",
        "rawOutput": { "output": output },
    });
    let followups = state.adapt_session_update(&mut done, None, true, true, false);
    assert_eq!(followups.len(), 1);
    assert_eq!(followups[0].0, "s1");
    assert_eq!(followups[0].1["sessionUpdate"], "agent_message_chunk");
    assert_eq!(followups[0].1["content"]["type"], "image");
    assert_eq!(followups[0].1["content"]["mimeType"], "image/png");
}

#[test]
fn v2_final_update_applies_verdict_and_live_updates_keep_v2_shapes() {
    let mut state = TernSessionState::new("s-v2".to_owned(), None);
    let mut created = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "v2-1",
        "name": "todo",
        "status": "pending",
    });
    state.adapt_session_update(&mut created, None, true, true, true);

    let mut finished = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "v2-1",
        "status": "completed",
        "capabilities": null,
        "_meta": { "horon-agent": { "verdict": "rejected" } },
    });
    state.adapt_session_update(&mut finished, None, true, true, true);
    assert_eq!(finished["status"], "failed");

    // Once the v2 todo finished, a later plan must not fold into the retired call.
    let mut plan = json!({
        "sessionUpdate": "plan",
        "entries": [{"content": "after", "status": "pending"}],
    });
    state.adapt_session_update(&mut plan, None, false, false, true);
    assert_eq!(plan["sessionUpdate"], "plan");

    let (consumed, updates) = state.on_server_event(
        &ServerEvent::Notification {
            from_session: "background_task".to_owned(),
            from_name: Some("Worker".to_owned()),
            notification_type: NotificationType::Message {
                scope: Some("task_transcript".to_owned()),
                tldr: Some("job-v2".to_owned()),
            },
            message: "child text\n".to_owned(),
        },
        false,
        true,
    );
    assert!(consumed);
    assert_eq!(updates[1].1["messageId"], "s-v2/task/job-v2:msg");

    let (_, tool_updates) = state.on_server_event(
        &ServerEvent::Notification {
            from_session: "background_task".to_owned(),
            from_name: Some("Worker".to_owned()),
            notification_type: NotificationType::Message {
                scope: None,
                tldr: None,
            },
            message: "**Background task progress** `job-v2` · `task: Worker` (`task`)\n\ntool: read".to_owned(),
        },
        false,
        true,
    );
    assert_eq!(tool_updates[0].1["sessionUpdate"], "tool_call_update");
}

#[test]
fn spend_tracker_handles_capitalized_provider_names_and_inclusive_openai_cache() {
    let temp = tempfile::tempdir().expect("tempdir");
    let cache = temp.path().join("cache");
    fs::create_dir_all(&cache).expect("cache dir");
    fs::write(
        cache.join("models_dev_pricing.json"),
        r#"{"providers":{"openai":{"gpt-5":{"input_usd_per_mtok":10,"output_usd_per_mtok":20,"cache_read_usd_per_mtok":1}}}}"#,
    )
    .expect("pricing");

    let mut state = TernSessionState::new("s1".to_owned(), Some(temp.path().to_path_buf()));
    let cost = state
        .record_tokens(
            "OpenAI",
            None,
            "gpt-5",
            TokenCounts {
                input: 1_000_000,
                output: 500_000,
                cache_read: Some(400_000),
                cache_creation: None,
            },
        )
        .expect("priced openai cost");
    // 600k uncached input ($6) + 500k output ($10) + 400k cache read ($0.40) = $16.40.
    let amount = cost["amount"].as_f64().expect("amount");
    assert!((amount - 16.4).abs() < 1e-9, "unexpected amount: {amount}");
}

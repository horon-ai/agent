//! Tests for the direct Chat Completions provider.
//!
//! Every network test drives a real loopback HTTP server and runs under a
//! deadline, so a stalled stream fails the test instead of hanging the suite.

use super::*;
use crate::chat::request::build_chat_completions_request;
use crate::chat::stream::{ChatStreamState, parse_chat_chunk};
use crate::test_support::{DEADLINE, MockServer, Reply, TEST_KEY, collect, sse_frame};
use horon_agent_message_types::{ContentBlock, Message, Role, StreamEvent, ToolDefinition};
use horon_agent_provider_core::Provider;
use serde_json::{Value, json};
// ---------------------------------------------------------------------------
// Helpers

pub(super) fn provider(url: &str) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::new(url, ChatAuth::Bearer, Some(TEST_KEY.to_string()), "test-model", vec![])
        .expect("provider builds")
}

fn tool_use_message() -> Message {
    Message {
        role: Role::Assistant,
        content: vec![
            ContentBlock::Text {
                text: "Checking the file.".to_string(),
                cache_control: None,
            },
            ContentBlock::ToolUse {
                id: "call_1".to_string(),
                name: "read".to_string(),
                input: json!({ "file_path": "a.txt" }),
                thought_signature: None,
            },
        ],
        timestamp: None,
        tool_duration_ms: None,
    }
}

// ---------------------------------------------------------------------------
// (a) Responses input -> chat messages

#[test]
fn responses_messages_become_chat_messages() {
    let messages = vec![
        Message::user("hello"),
        tool_use_message(),
        Message::tool_result("call_1", "file body", false),
        Message::user("thanks"),
    ];

    let body = build_chat_completions_request("test-model", &messages, &[], "You are helpful.", Some("high"));
    let chat = body["messages"].as_array().expect("messages array");

    assert_eq!(chat[0], json!({ "role": "system", "content": "You are helpful." }));
    assert_eq!(chat[1], json!({ "role": "user", "content": "hello" }));
    assert_eq!(chat[2]["role"], json!("assistant"));
    assert_eq!(chat[2]["content"], json!("Checking the file."));
    assert_eq!(chat[2]["tool_calls"][0]["id"], json!("call_1"));
    assert_eq!(chat[2]["tool_calls"][0]["type"], json!("function"));
    assert_eq!(chat[2]["tool_calls"][0]["function"]["name"], json!("read"));
    assert_eq!(
        chat[2]["tool_calls"][0]["function"]["arguments"],
        json!("{\"file_path\":\"a.txt\"}")
    );
    assert_eq!(
        chat[3],
        json!({ "role": "tool", "tool_call_id": "call_1", "content": "file body" })
    );
    assert_eq!(chat[4], json!({ "role": "user", "content": "thanks" }));

    assert_eq!(body["stream"], json!(true));
    assert_eq!(body["stream_options"]["include_usage"], json!(true));
    assert_eq!(body["reasoning_effort"], json!("high"));
    assert!(body.get("tools").is_none(), "no tools were declared");
}

// ---------------------------------------------------------------------------
// (b) tools -> chat tools[].function

#[test]
fn tools_become_chat_function_definitions() {
    let tools = vec![ToolDefinition::new(
        "read",
        "Read a file",
        json!({
            "type": "object",
            "properties": { "file_path": { "type": "string" } },
            "required": ["file_path"]
        }),
    )];

    let body = build_chat_completions_request("test-model", &[], &tools, "", None);
    let definitions = body["tools"].as_array().expect("tools array");
    assert_eq!(definitions.len(), 1);
    assert_eq!(definitions[0]["type"], json!("function"));
    assert_eq!(definitions[0]["function"]["name"], json!("read"));
    assert_eq!(definitions[0]["function"]["description"], json!("Read a file"));
    assert_eq!(
        definitions[0]["function"]["parameters"]["properties"]["file_path"]["type"],
        json!("string")
    );
    assert_eq!(body["tool_choice"], json!("auto"));
}

/// A model writes only the arguments it uses: neither wire asks for the others
/// as null. A reference is inlined, for servers that do not follow one.
#[test]
fn optional_arguments_stay_optional() {
    let schema = json!({
        "type": "object",
        "properties": {
            "path": { "type": "string" },
            "limit": { "type": "integer" },
            "range": { "$ref": "#/$defs/range" }
        },
        "required": ["path"],
        "$defs": { "range": { "type": "object", "properties": { "from": { "type": "integer" } } } }
    });
    let tools = vec![ToolDefinition::new("read", "Read a file", schema)];

    let body = build_chat_completions_request("test-model", &[], &tools, "", None);
    let chat = &body["tools"][0]["function"];
    assert_eq!(chat.get("strict"), None);
    let responses = &crate::request::build_tools(&tools)[0];
    assert_eq!(
        responses["strict"],
        json!(false),
        "Responses takes a missing value for true"
    );
    for parameters in [&chat["parameters"], &responses["parameters"]] {
        assert_eq!(parameters["required"], json!(["path"]));
        assert_eq!(parameters["properties"]["limit"], json!({ "type": "integer" }));
        assert_eq!(
            parameters["properties"]["range"]["properties"]["from"],
            json!({ "type": "integer" })
        );
    }
}

// ---------------------------------------------------------------------------
// (b') one function-parameters root for a multi-action tool (#596)

// ---------------------------------------------------------------------------
// (c) chunk sequence -> StreamEvent sequence

// ---------------------------------------------------------------------------
// (d) HTTP failures are classified

#[tokio::test]
async fn http_failures_surface_as_errors_without_the_key() {
    tokio::time::timeout(DEADLINE, async {
        for (status, marker) in [
            (401, "authentication failed"),
            (429, "rate limit"),
            (500, "server error"),
        ] {
            let server = MockServer::start(Reply::status(
                status,
                &format!("upstream rejected the request with the key {TEST_KEY}"),
            ));
            let provider = provider(&format!("{}/v1", server.url));
            let error = provider
                .complete(&[], &[], "system", None)
                .await
                .err()
                .expect("an HTTP failure is an error");
            let message = error.to_string();
            assert!(message.contains(&format!("HTTP {status}")), "{message}");
            assert!(message.contains(marker), "{message}");
            assert!(!message.contains(TEST_KEY), "the credential leaked into {message}");
            assert!(message.contains("[redacted]"), "{message}");
        }
    })
    .await
    .expect("HTTP failure checks finish within the deadline");
}

// ---------------------------------------------------------------------------
// (e) malformed input becomes an error event, never a panic

#[tokio::test]
async fn truncated_stream_yields_error_event() {
    tokio::time::timeout(DEADLINE, async {
        let partial = sse_frame(json!({ "choices": [{ "delta": { "content": "half" } }] }));
        let server = MockServer::start(Reply::sse(&[&partial]));
        let provider = provider(&format!("{}/v1", server.url));
        let mut stream = provider.complete(&[], &[], "system", None).await.expect("stream opens");
        let events = collect(&mut stream).await;

        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::TextDelta(text) if text == "half")),
            "{events:?}"
        );
        assert!(
            matches!(events.last(), Some(StreamEvent::Error { message, .. })
                if message.contains("ended before the response finished")),
            "a stream that stops before finish_reason is truncated, not complete: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, StreamEvent::MessageEnd { .. })),
            "a truncated stream must not look complete: {events:?}"
        );
    })
    .await
    .expect("truncated stream checks finish within the deadline");
}

// ---------------------------------------------------------------------------
// Servers that bend the format

/// The name and full arguments of every call, and the text around them.
fn calls_and_text(events: &[StreamEvent]) -> (Vec<(String, String)>, String) {
    let mut calls: Vec<(String, String, String)> = Vec::new();
    let mut text = String::new();
    for event in events {
        match event {
            StreamEvent::ToolUseStart { id, name } => calls.push((id.clone(), name.clone(), String::new())),
            StreamEvent::ToolInputDeltaFor { id, delta } => {
                let mut open: Vec<_> = calls.iter_mut().filter(|call| call.0 == *id).collect();
                assert_eq!(open.len(), 1, "an id names one call: {events:?}");
                open[0].2.push_str(delta);
            }
            StreamEvent::TextDelta(delta) => text.push_str(delta),
            _ => {}
        }
    }
    (calls.into_iter().map(|(_, name, input)| (name, input)).collect(), text)
}

#[test]
fn parallel_calls_stay_apart_whatever_index_and_id_the_server_gives() {
    let call = |index: Value, id: &str, arguments: &str| {
        let mut call = json!({ "id": id, "function": { "name": "read ", "arguments": arguments } });
        if !index.is_null() {
            call["index"] = index;
        }
        json!({ "choices": [{ "delta": { "tool_calls": [call] } }] }).to_string()
    };
    for (case, frames) in [
        (
            "one index",
            [call(json!(0), "a", "{\"n\":1}"), call(json!(0), "b", "{\"n\":2}")],
        ),
        (
            "no index",
            [call(Value::Null, "a", "{\"n\":1}"), call(Value::Null, "b", "{\"n\":2}")],
        ),
        (
            "one id",
            [call(json!(0), "a", "{\"n\":1}"), call(json!(1), "a", "{\"n\":2}")],
        ),
        (
            "no id",
            [call(json!(0), "", "{\"n\":1}"), call(json!(1), "", "{\"n\":2}")],
        ),
    ] {
        let mut state = ChatStreamState::default();
        let mut pending = std::collections::VecDeque::new();
        let mut events = Vec::new();
        for frame in frames.iter().map(String::as_str).chain(["[DONE]"]) {
            events.extend(parse_chat_chunk(frame, &mut state, &mut pending, None));
            events.extend(pending.drain(..));
        }
        let (calls, _) = calls_and_text(&events);
        let expected = [1, 2].map(|n| ("read".to_string(), format!("{{\"n\":{n}}}")));
        assert_eq!(calls, expected, "{case}: {events:?}");
    }
}

#[tokio::test]
async fn a_body_that_is_no_event_stream_is_read_or_shown() {
    tokio::time::timeout(DEADLINE, async {
        let whole = json!({ "choices": [{
            "message": { "role": "assistant", "content": "whole answer" },
            "finish_reason": "stop"
        }] })
        .to_string();
        for (body, expected) in [
            (whole.as_str(), Ok("whole answer")),
            ("<html>Sign in</html>", Err("Sign in")),
        ] {
            let server = MockServer::start(Reply::sse(&[body]));
            let provider = provider(&format!("{}/v1", server.url));
            let mut stream = provider.complete(&[], &[], "system", None).await.expect("stream opens");
            let events = collect(&mut stream).await;
            match (expected, events.last()) {
                (Ok(text), Some(StreamEvent::MessageEnd { .. })) => assert_eq!(calls_and_text(&events).1, text),
                (Err(shown), Some(StreamEvent::Error { message, .. })) => assert!(message.contains(shown), "{message}"),
                (expected, _) => panic!("expected {expected:?}, got {events:?}"),
            }
        }
    })
    .await
    .expect("plain body checks finish within the deadline");
}

// ---------------------------------------------------------------------------
// Happy path over the real transport

#[tokio::test]
async fn streams_tool_call_split_across_chunks() {
    tokio::time::timeout(DEADLINE, async {
        let first = sse_frame(json!({
            "id": "chatcmpl-1",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_abc",
                        "type": "function",
                        "function": { "name": "read", "arguments": "{\"file_" }
                    }]
                }
            }]
        }));
        let second = sse_frame(json!({
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{ "index": 0, "function": { "arguments": "path\":\"notes.md\"}" } }]
                }
            }]
        }));
        let finishing = sse_frame(json!({
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
        }));
        let usage = sse_frame(json!({
            "choices": [],
            "usage": { "prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16 }
        }));
        let done = "data: [DONE]\n\n";
        let server = MockServer::start(Reply::sse(&[&first, &second, &finishing, &usage, done]));

        let provider = provider(&format!("{}/v1", server.url));
        let mut stream = provider.complete(&[], &[], "system", None).await.expect("stream opens");
        let events = collect(&mut stream).await;

        let start = events
            .iter()
            .position(|event| matches!(event, StreamEvent::ToolUseStart { .. }))
            .expect("tool start");
        assert!(
            matches!(&events[start], StreamEvent::ToolUseStart { id, name } if id == "call_abc" && name == "read"),
            "{events:?}"
        );

        let fragments: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::ToolInputDeltaFor { id, delta } if id == "call_abc" => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(fragments, vec!["{\"file_", "path\":\"notes.md\"}"], "{events:?}");
        assert_eq!(fragments.concat(), "{\"file_path\":\"notes.md\"}");

        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::ToolUseEndFor { id } if id == "call_abc")),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                StreamEvent::TokenUsage {
                    input_tokens: Some(12),
                    output_tokens: Some(4),
                    ..
                }
            )),
            "{events:?}"
        );
        assert!(
            matches!(events.last(), Some(StreamEvent::MessageEnd { stop_reason })
                if stop_reason.as_deref() == Some("tool_calls")),
            "{events:?}"
        );

        let requests = server.requests();
        assert_eq!(requests.len(), 1, "one streaming request");
        assert_eq!(requests[0].path, "/v1/chat/completions");
        let body: Value = serde_json::from_str(&requests[0].body).expect("request body is JSON");
        assert_eq!(body["model"], json!("test-model"));
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["messages"][0], json!({ "role": "system", "content": "system" }));
    })
    .await
    .expect("tool-call streaming finishes within the deadline");
}

// ---------------------------------------------------------------------------
// Transport and provider state

/// horon-agent owns summary compaction for this provider: it asks the same
/// Chat Completions model for a summary, so manual and proactive compaction
/// are available even though no native compaction artifact exists.
#[test]
fn summary_compaction_is_available_for_the_chat_provider() {
    let provider = OpenAiCompatibleProvider::new(
        "http://127.0.0.1:9/v1",
        ChatAuth::None,
        None,
        "alpha",
        vec!["alpha".to_string()],
    )
    .expect("provider");
    assert!(provider.supports_compaction());
    assert!(provider.uses_horon_agent_compaction());
}

// ---------------------------------------------------------------------------
// Per-turn effort keyword override

fn sent_body(provider: &OpenAiCompatibleProvider, tools: &[ToolDefinition]) -> Value {
    let (body, _, _) = provider.build_body(&[Message::user("hi")], tools, "", None);
    serde_json::from_slice(&body).expect("the request body is JSON")
}

#[test]
fn every_wire_sends_the_callers_tools_from_any_fork() {
    let schema = json!({"type": "object", "properties": {"path": {"type": "string"}}});
    let tool = |name: &str| ToolDefinition::new(name, "Runs.", schema.clone());
    let (both, one) = ([tool("first"), tool("second")], [tool("second")]);
    for wire in [
        WireProtocol::ChatCompletions,
        WireProtocol::Responses,
        WireProtocol::AnthropicMessages,
        WireProtocol::GeminiGenerateContent,
    ] {
        let parent = provider("http://127.0.0.1:1/v1").with_wire(wire);
        let fork = parent.clone_for_fork();
        for sender in [&parent, &fork, &parent] {
            let sent = sent_body(sender, &both)["tools"].to_string();
            assert!(
                sent.contains("\"first\"") && sent.contains("\"second\""),
                "{wire:?}: {sent}"
            );
            let sent = sent_body(sender, &one)["tools"].to_string();
            assert!(
                !sent.contains("\"first\"") && sent.contains("\"second\""),
                "{wire:?}: {sent}"
            );
        }
    }
}

/// Copies would fill the cache and push out the catalogs of other callers.
#[test]
fn sessions_that_start_together_share_one_catalog() {
    let cache = WireToolsCache::default();
    let tools = [ToolDefinition::new("read", "Reads.", json!({"type": "object"}))];
    let all_building = std::sync::Barrier::new(4);
    let request = || {
        cache.get(&tools, Default::default, |_| {
            all_building.wait();
            Some(ToolsField::Tree(json!([])))
        })
    };
    let catalogs: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4).map(|_| scope.spawn(request)).collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("a catalog"))
            .collect()
    });
    assert!(catalogs.iter().all(|catalog| Arc::ptr_eq(catalog, &catalogs[0])));
}

#[test]
fn a_profile_that_sets_its_own_tools_keeps_them() {
    let provider = provider("http://127.0.0.1:1/v1").with_extra_body(json!({"tools": [{"type": "web_search"}]}));
    let tools = [ToolDefinition::new("read", "Reads.", json!({"type": "object"}))];
    assert_eq!(sent_body(&provider, &tools)["tools"], json!([{"type": "web_search"}]));
}

#[test]
fn clear_service_tier_restores_extra_body_and_drops_session_override() {
    let provider = provider("http://127.0.0.1:1/v1").with_extra_body(json!({"service_tier": "flex"}));
    assert_eq!(sent_body(&provider, &[])["service_tier"], json!("flex"));
    provider.set_service_tier("priority").unwrap();
    assert_eq!(provider.service_tier().as_deref(), Some("priority"));
    assert_eq!(sent_body(&provider, &[])["service_tier"], json!("priority"));
    provider.set_service_tier("off").unwrap();
    assert_eq!(provider.service_tier(), None);
    assert!(sent_body(&provider, &[]).get("service_tier").is_none());
    provider.clear_service_tier();
    assert_eq!(provider.service_tier(), None);
    assert_eq!(sent_body(&provider, &[])["service_tier"], json!("flex"));
}

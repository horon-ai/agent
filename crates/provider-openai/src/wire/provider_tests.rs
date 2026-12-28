//! End-to-end routing tests for the four wire shapes one provider speaks.
//!
//! Each test drives the real provider against a loopback HTTP fake, so the path
//! the request reached, the credential header it carried, the body it built, the
//! stream it parsed and the metadata it reports are all observed on the wire
//! rather than read back from a builder call.

use super::WireProtocol;
use crate::chat::OpenAiCompatibleProvider;
use crate::chat::transport::ChatAuth;
use crate::test_support::{DEADLINE, MockServer, Reply, TEST_KEY, collect, sse_frame};
use horon_agent_message_types::{ContentBlock, Message, Role, StreamEvent};
use horon_agent_provider_core::Provider;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Helpers

const ALL_WIRES: [WireProtocol; 4] = [
    WireProtocol::ChatCompletions,
    WireProtocol::Responses,
    WireProtocol::AnthropicMessages,
    WireProtocol::GeminiGenerateContent,
];

/// The credential header each endpoint documents for its own protocol.
fn auth_for(wire: WireProtocol) -> ChatAuth {
    match wire {
        WireProtocol::ChatCompletions | WireProtocol::Responses => ChatAuth::Bearer,
        WireProtocol::AnthropicMessages => ChatAuth::Header {
            header: "x-api-key".to_string(),
        },
        WireProtocol::GeminiGenerateContent => ChatAuth::Header {
            header: "x-goog-api-key".to_string(),
        },
    }
}

fn wire_provider(base_url: &str, wire: WireProtocol, model: &str) -> OpenAiCompatibleProvider {
    OpenAiCompatibleProvider::new(
        base_url,
        auth_for(wire),
        Some(TEST_KEY.to_string()),
        model,
        vec![model.to_string()],
    )
    .expect("provider builds")
    .with_wire(wire)
}

/// Concatenated text the model streamed, in arrival order.
fn streamed_text(events: &[StreamEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn recorded_body(server: &MockServer, index: usize) -> Value {
    let requests = server.requests();
    let request = requests
        .get(index)
        .unwrap_or_else(|| panic!("request {index} was not recorded"));
    serde_json::from_str(&request.body).expect("a recorded request body is JSON")
}

/// One `data:` frame per event of a small text answer, so every wire's stream is
/// exercised with its own protocol's shape.
fn text_stream_frames(wire: WireProtocol) -> Vec<String> {
    match wire {
        WireProtocol::ChatCompletions => vec![
            sse_frame(json!({ "choices": [{ "index": 0, "delta": { "content": "Hel" } }] })),
            sse_frame(json!({ "choices": [{ "index": 0, "delta": { "content": "lo" } }] })),
            "data: [DONE]\n\n".to_string(),
        ],
        WireProtocol::Responses => vec![
            sse_frame(json!({ "type": "response.output_text.delta", "delta": "Hel" })),
            sse_frame(json!({ "type": "response.output_text.delta", "delta": "lo" })),
            sse_frame(json!({
                "type": "response.completed",
                "response": { "status": "completed", "usage": { "input_tokens": 3, "output_tokens": 2 } }
            })),
        ],
        WireProtocol::AnthropicMessages => vec![
            sse_frame(json!({
                "type": "message_start",
                "message": { "usage": { "input_tokens": 3, "output_tokens": 0 } }
            })),
            sse_frame(json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": { "type": "text", "text": "" }
            })),
            sse_frame(json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": { "type": "text_delta", "text": "Hel" }
            })),
            sse_frame(json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": { "type": "text_delta", "text": "lo" }
            })),
            sse_frame(json!({ "type": "content_block_stop", "index": 0 })),
            sse_frame(json!({
                "type": "message_delta",
                "delta": { "stop_reason": "end_turn" },
                "usage": { "output_tokens": 2 }
            })),
            sse_frame(json!({ "type": "message_stop" })),
        ],
        WireProtocol::GeminiGenerateContent => vec![
            sse_frame(json!({ "candidates": [{ "content": { "parts": [{ "text": "Hel" }] } }] })),
            sse_frame(json!({
                "candidates": [{
                    "content": { "parts": [{ "text": "lo" }] },
                    "finishReason": "STOP"
                }]
            })),
        ],
    }
}

/// A reply that parses cleanly to end of body for `wire`.
fn text_reply(wire: WireProtocol) -> Reply {
    let frames = text_stream_frames(wire);
    let parts: Vec<&str> = frames.iter().map(String::as_str).collect();
    Reply::sse(&parts)
}

/// A body that closes the stream without content, for tests that only care about
/// the request a wire built.
fn empty_reply(wire: WireProtocol) -> Reply {
    let frame = match wire {
        WireProtocol::ChatCompletions => "data: [DONE]\n\n".to_string(),
        WireProtocol::Responses => sse_frame(json!({ "type": "response.completed", "response": {} })),
        WireProtocol::AnthropicMessages => sse_frame(json!({ "type": "message_stop" })),
        WireProtocol::GeminiGenerateContent => sse_frame(json!({ "candidates": [{ "finishReason": "STOP" }] })),
    };
    Reply::sse(&[&frame])
}

/// Every object in `value` whose `key` equals `expected`.
fn collect_matching<'a>(value: &'a Value, key: &str, expected: &str, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            if map.get(key).and_then(Value::as_str) == Some(expected) {
                out.push(value);
            }
            for child in map.values() {
                collect_matching(child, key, expected, out);
            }
        }
        Value::Array(items) => {
            for child in items {
                collect_matching(child, key, expected, out);
            }
        }
        _ => {}
    }
}

fn matching<'a>(value: &'a Value, key: &str, expected: &str) -> Vec<&'a Value> {
    let mut out = Vec::new();
    collect_matching(value, key, expected, &mut out);
    out
}

// ---------------------------------------------------------------------------
// (a) Request path, credential header and body shape, per wire

#[tokio::test]
async fn each_wire_posts_to_its_own_path_with_its_own_credential_header() {
    tokio::time::timeout(DEADLINE, async {
        for wire in ALL_WIRES {
            let server = MockServer::start(empty_reply(wire));
            let provider = wire_provider(&format!("{}/v1", server.url), wire, "g-test");
            let mut stream = provider
                .complete(&[Message::user("hi")], &[], "system", None)
                .await
                .unwrap_or_else(|error| panic!("{wire:?} stream opens: {error}"));
            let _ = collect(&mut stream).await;

            let requests = server.requests();
            let request = requests.first().unwrap_or_else(|| panic!("{wire:?} sent no request"));
            let expected_path = match wire {
                WireProtocol::ChatCompletions => "/v1/chat/completions",
                WireProtocol::Responses => "/v1/responses",
                WireProtocol::AnthropicMessages => "/v1/messages",
                WireProtocol::GeminiGenerateContent => "/v1/models/g-test:streamGenerateContent?alt=sse",
            };
            assert_eq!(request.path, expected_path, "{wire:?}");

            match wire {
                WireProtocol::ChatCompletions | WireProtocol::Responses => {
                    assert_eq!(
                        request.header("authorization"),
                        Some(format!("Bearer {TEST_KEY}").as_str()),
                        "{wire:?}"
                    );
                }
                WireProtocol::AnthropicMessages => {
                    assert_eq!(request.header("x-api-key"), Some(TEST_KEY), "{wire:?}");
                    assert!(request.header("authorization").is_none(), "{wire:?}");
                }
                WireProtocol::GeminiGenerateContent => {
                    assert_eq!(request.header("x-goog-api-key"), Some(TEST_KEY), "{wire:?}");
                    assert!(request.header("authorization").is_none(), "{wire:?}");
                }
            }
        }
    })
    .await
    .expect("path and header checks finish within the deadline");
}

#[tokio::test]
async fn each_wire_builds_its_own_body_shape() {
    tokio::time::timeout(DEADLINE, async {
        for wire in ALL_WIRES {
            let server = MockServer::start(empty_reply(wire));
            let provider = wire_provider(&format!("{}/v1", server.url), wire, "g-test");
            let mut stream = provider
                .complete(&[Message::user("hi")], &[], "system prompt", None)
                .await
                .unwrap_or_else(|error| panic!("{wire:?} stream opens: {error}"));
            let _ = collect(&mut stream).await;

            let body = recorded_body(&server, 0);
            match wire {
                WireProtocol::ChatCompletions => {
                    assert!(body["messages"].is_array(), "{body}");
                    assert!(body.get("input").is_none(), "{body}");
                    assert_eq!(body["messages"][0]["content"], json!("system prompt"), "{body}");
                }
                WireProtocol::Responses => {
                    assert!(body["input"].is_array(), "{body}");
                    assert_eq!(body["store"], json!(false), "{body}");
                    assert_eq!(body["instructions"], json!("system prompt"), "{body}");
                }
                WireProtocol::AnthropicMessages => {
                    assert!(body["max_tokens"].as_u64().is_some(), "{body}");
                    assert!(body["messages"].is_array(), "{body}");
                    assert_eq!(body["messages"][0]["role"], json!("user"), "{body}");
                    assert_eq!(body["system"][0]["text"], json!("system prompt"), "{body}");
                }
                WireProtocol::GeminiGenerateContent => {
                    assert!(body["contents"].is_array(), "{body}");
                    assert!(
                        body.get("model").is_none(),
                        "the model lives in the URL, not the body: {body}"
                    );
                    assert_eq!(
                        body["systemInstruction"]["parts"][0]["text"],
                        json!("system prompt"),
                        "{body}"
                    );
                }
            }
        }
    })
    .await
    .expect("body shape checks finish within the deadline");
}

// ---------------------------------------------------------------------------
// (b) Streamed text, in order, through each wire's parser

#[tokio::test]
async fn each_wire_streams_its_text_in_order() {
    tokio::time::timeout(DEADLINE, async {
        for wire in ALL_WIRES {
            let server = MockServer::start(text_reply(wire));
            let provider = wire_provider(&format!("{}/v1", server.url), wire, "g-test");
            let mut stream = provider
                .complete(&[Message::user("hi")], &[], "system", None)
                .await
                .unwrap_or_else(|error| panic!("{wire:?} stream opens: {error}"));
            let events = collect(&mut stream).await;

            let deltas: Vec<&str> = events
                .iter()
                .filter_map(|event| match event {
                    StreamEvent::TextDelta(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(deltas, vec!["Hel", "lo"], "{wire:?}: {events:?}");
            assert_eq!(streamed_text(&events), "Hello", "{wire:?}");
        }
    })
    .await
    .expect("stream checks finish within the deadline");
}

// ---------------------------------------------------------------------------
// (c) Tool call round trip: the second request carries the result in the wire's
//     own shape, addressed the way that protocol addresses results

#[tokio::test]
async fn responses_tool_round_trip_carries_the_output_by_call_id() {
    tokio::time::timeout(DEADLINE, async {
        let first = [
            sse_frame(json!({
                "type": "response.output_item.added",
                "output_index": 0,
                "item": {
                    "type": "function_call", "id": "fc_1", "call_id": "call_1",
                    "name": "read", "arguments": ""
                }
            })),
            sse_frame(json!({
                "type": "response.function_call_arguments.delta",
                "output_index": 0, "item_id": "fc_1", "delta": "{\"file\":\"a.txt\"}"
            })),
            sse_frame(json!({
                "type": "response.function_call_arguments.done",
                "output_index": 0, "item_id": "fc_1", "arguments": "{\"file\":\"a.txt\"}"
            })),
            sse_frame(json!({ "type": "response.completed", "response": { "status": "completed" } })),
        ];
        let parts: Vec<&str> = first.iter().map(String::as_str).collect();
        let server = MockServer::start_sequence(vec![Reply::sse(&parts), empty_reply(WireProtocol::Responses)]);
        let provider = wire_provider(&format!("{}/v1", server.url), WireProtocol::Responses, "g-test");

        let mut stream = provider
            .complete(&[Message::user("read the file")], &[], "system", None)
            .await
            .expect("first stream opens");
        let events = collect(&mut stream).await;
        assert!(
            events.iter().any(
                |event| matches!(event, StreamEvent::ToolUseStart { id, name } if id == "call_1" && name == "read")
            ),
            "{events:?}"
        );

        let history = vec![
            Message::user("read the file"),
            Message {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolUse {
                    id: "call_1".to_string(),
                    name: "read".to_string(),
                    input: json!({ "file": "a.txt" }),
                    thought_signature: None,
                }],
                timestamp: None,
                tool_duration_ms: None,
            },
            Message::tool_result("call_1", "file body", false),
        ];
        let mut stream = provider
            .complete(&history, &[], "system", None)
            .await
            .expect("second stream opens");
        let _ = collect(&mut stream).await;

        let body = recorded_body(&server, 1);
        let outputs = matching(&body, "type", "function_call_output");
        assert_eq!(outputs.len(), 1, "{body}");
        assert_eq!(outputs[0]["call_id"], json!("call_1"), "{body}");
        assert_eq!(outputs[0]["output"], json!("file body"), "{body}");
    })
    .await
    .expect("round trip finishes within the deadline");
}

#[tokio::test]
async fn anthropic_tool_round_trip_carries_the_result_by_tool_use_id() {
    tokio::time::timeout(DEADLINE, async {
        let first = [
            sse_frame(json!({
                "type": "message_start",
                "message": { "usage": { "input_tokens": 5, "output_tokens": 0 } }
            })),
            sse_frame(json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": { "type": "tool_use", "id": "toolu_1", "name": "read", "input": {} }
            })),
            sse_frame(json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": { "type": "input_json_delta", "partial_json": "{\"file\":\"a.txt\"}" }
            })),
            sse_frame(json!({ "type": "content_block_stop", "index": 0 })),
            sse_frame(json!({
                "type": "message_delta",
                "delta": { "stop_reason": "tool_use" },
                "usage": { "output_tokens": 4 }
            })),
            sse_frame(json!({ "type": "message_stop" })),
        ];
        let parts: Vec<&str> = first.iter().map(String::as_str).collect();
        let server = MockServer::start_sequence(vec![Reply::sse(&parts), empty_reply(WireProtocol::AnthropicMessages)]);
        let provider = wire_provider(
            &format!("{}/v1", server.url),
            WireProtocol::AnthropicMessages,
            "claude-opus-4-7",
        );

        let mut stream = provider
            .complete(&[Message::user("read the file")], &[], "system", None)
            .await
            .expect("first stream opens");
        let events = collect(&mut stream).await;
        assert!(
            events.iter().any(
                |event| matches!(event, StreamEvent::ToolUseStart { id, name } if id == "toolu_1" && name == "read")
            ),
            "{events:?}"
        );

        let history = vec![
            Message::user("read the file"),
            Message {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolUse {
                    id: "toolu_1".to_string(),
                    name: "read".to_string(),
                    input: json!({ "file": "a.txt" }),
                    thought_signature: None,
                }],
                timestamp: None,
                tool_duration_ms: None,
            },
            Message::tool_result("toolu_1", "file body", false),
        ];
        let mut stream = provider
            .complete(&history, &[], "system", None)
            .await
            .expect("second stream opens");
        let _ = collect(&mut stream).await;

        let body = recorded_body(&server, 1);
        let results = matching(&body, "type", "tool_result");
        assert_eq!(results.len(), 1, "{body}");
        assert_eq!(results[0]["tool_use_id"], json!("toolu_1"), "{body}");
        assert_eq!(results[0]["content"], json!("file body"), "{body}");
    })
    .await
    .expect("round trip finishes within the deadline");
}

/// Current models refuse a request whose thinking blocks were signed over
/// another system prompt. The conversation goes on without those blocks, and the
/// next request does not send them again.
#[tokio::test]
async fn anthropic_thinking_the_endpoint_refuses_is_left_out_from_then_on() {
    tokio::time::timeout(DEADLINE, async {
        let wire = WireProtocol::AnthropicMessages;
        let refusal = json!({"type": "error", "error": {
            "type": "invalid_request_error",
            "message": "messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation."
        }});
        let first = [
            sse_frame(json!({"type": "content_block_start", "index": 0,
                "content_block": {"type": "thinking", "thinking": "", "signature": "signed"}})),
            sse_frame(json!({"type": "content_block_stop", "index": 0})),
            sse_frame(json!({"type": "message_stop"})),
        ];
        let parts: Vec<&str> = first.iter().map(String::as_str).collect();
        let server = MockServer::start_sequence(vec![
            Reply::sse(&parts),
            Reply::status(400, &refusal.to_string()),
            empty_reply(wire),
            empty_reply(wire),
        ]);
        let provider = wire_provider(&format!("{}/v1", server.url), wire, "claude-opus-5-5");
        let mut stream = provider
            .complete(&[Message::user("hi")], &[], "system", None)
            .await
            .expect("first stream opens");
        let thinking = collect(&mut stream).await.into_iter().find_map(|event| match event {
            StreamEvent::ProviderNative { provider, item } => Some(ContentBlock::ProviderNative { provider, item }),
            _ => None,
        });

        // A name no provider accepts must not end the session either.
        let answer = Message {
            role: Role::Assistant,
            content: vec![
                thinking.expect("the signed block is stored"),
                ContentBlock::ToolUse {
                    id: "toolu_1".to_string(),
                    name: "files.read!".to_string(),
                    input: json!({}),
                    thought_signature: None,
                },
            ],
            timestamp: None,
            tool_duration_ms: None,
        };
        let history = [
            Message::user("hi"),
            answer,
            Message::tool_result("toolu_1", "unknown tool", true),
        ];
        for _ in 0..2 {
            let mut stream = provider
                .complete(&history, &[], "another system", None)
                .await
                .expect("the conversation goes on");
            collect(&mut stream).await;
        }

        let thinking_sent: Vec<usize> = (1..4)
            .map(|index| matching(&recorded_body(&server, index), "type", "thinking").len())
            .collect();
        assert_eq!(thinking_sent, [1, 0, 0]);
        assert_eq!(
            matching(&recorded_body(&server, 3), "type", "tool_use")[0]["name"],
            json!("files_read_")
        );
    })
    .await
    .expect("round trip finishes within the deadline");
}

#[tokio::test]
async fn gemini_tool_round_trip_addresses_the_output_by_function_name() {
    tokio::time::timeout(DEADLINE, async {
        let first = [sse_frame(json!({
            "candidates": [{
                "content": { "parts": [{ "functionCall": { "id": "call_9", "name": "read", "args": { "file": "a.txt" } } }] },
                "finishReason": "STOP"
            }]
        }))];
        let parts: Vec<&str> = first.iter().map(String::as_str).collect();
        let server = MockServer::start_sequence(vec![
            Reply::sse(&parts),
            empty_reply(WireProtocol::GeminiGenerateContent),
        ]);
        let provider = wire_provider(
            &format!("{}/v1", server.url),
            WireProtocol::GeminiGenerateContent,
            "gemini-3-pro",
        );

        let mut stream = provider
            .complete(&[Message::user("read the file")], &[], "system", None)
            .await
            .expect("first stream opens");
        let events = collect(&mut stream).await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event, StreamEvent::ToolUseStart { id, name } if id == "call_9" && name == "read")),
            "{events:?}"
        );

        let history = vec![
            Message::user("read the file"),
            Message {
                role: Role::Assistant,
                content: vec![ContentBlock::ToolUse {
                    id: "call_9".to_string(),
                    name: "read".to_string(),
                    input: json!({ "file": "a.txt" }),
                    thought_signature: None,
                }],
                timestamp: None,
                tool_duration_ms: None,
            },
            Message::tool_result("call_9", "file body", false),
        ];
        let mut stream = provider
            .complete(&history, &[], "system", None)
            .await
            .expect("second stream opens");
        let _ = collect(&mut stream).await;

        let body = recorded_body(&server, 1);
        let responses: Vec<&Value> = body["contents"]
            .as_array()
            .map(|turns| {
                turns
                    .iter()
                    .filter_map(|turn| turn["parts"].as_array())
                    .flatten()
                    .filter_map(|part| part.get("functionResponse"))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(responses.len(), 1, "{body}");
        assert_eq!(responses[0]["name"], json!("read"), "{body}");
        assert_eq!(responses[0]["response"]["output"], json!("file body"), "{body}");
    })
    .await
    .expect("round trip finishes within the deadline");
}

/// A history from another model holds calls without a signature and maybe an
/// image type Gemini cannot read; either one makes it refuse every request.
#[test]
fn gemini_reads_a_history_from_another_model() {
    use super::gemini::build_generate_content_request;

    let call = |id: &str| ContentBlock::ToolUse {
        id: id.to_string(),
        name: "read".to_string(),
        input: json!({}),
        thought_signature: None,
    };
    let message = |role, content| Message {
        role,
        content,
        timestamp: None,
        tool_duration_ms: None,
    };
    let history = [
        Message::user("look"),
        message(Role::Assistant, vec![call("a"), call("b")]),
        message(
            Role::User,
            vec![ContentBlock::Image {
                media_type: "image/gif".to_string(),
                data: "R0lG".to_string(),
            }],
        ),
    ];
    let body = |model, effort| build_generate_content_request(model, &history, &[], "", Some(effort), None);

    let newer = body("gemini-4-argon", "xhigh");
    let calls = &newer["contents"][1]["parts"];
    assert_eq!(calls[0]["thoughtSignature"], json!("skip_thought_signature_validator"));
    assert_eq!(calls[1].get("thoughtSignature"), None);
    let image = &newer["contents"][2]["parts"][0];
    assert!(
        image["text"].as_str().is_some_and(|text| text.contains("image/gif")),
        "{image}"
    );

    let older = body("models/gemini-2.5-pro", "high");
    assert_eq!(older["contents"][1]["parts"][0].get("thoughtSignature"), None);

    // The levels each model documents.
    for (model, effort, level) in [
        ("gemini-4-argon", "xhigh", "HIGH"),
        ("gemini-4-argon", "minimal", "LOW"),
        ("gemini-3.8-flash", "minimal", "LOW"),
        ("gemini-3.6-flash", "minimal", "MINIMAL"),
        ("gemini-3.6-flash", "xhigh", "HIGH"),
        ("gemini-helium", "minimal", "MINIMAL"),
        ("gemini-4-neon", "xhigh", "XHIGH"),
    ] {
        let sent = &body(model, effort)["generationConfig"]["thinkingConfig"]["thinkingLevel"];
        assert_eq!(sent, &json!(level), "{model} {effort}");
    }
}

// ---------------------------------------------------------------------------
// (d) `extra_body` wins over a field the builder generated, on every wire

// ---------------------------------------------------------------------------
// (e) Metadata the provider reports for the selected wire

// ---------------------------------------------------------------------------
// (f) A tool schema the wire cannot carry leaves a receipt on the session

// ---------------------------------------------------------------------------
// (g) The strict wires see one merged user turn, not two

// ---------------------------------------------------------------------------
// (h) The Chat Completions wire is unchanged by the switch

#[test]
fn gemini_parser_saturates_overflowing_token_counts_without_panicking() {
    use super::gemini::GeminiParser;
    use super::sse::WireParser;
    use std::collections::VecDeque;

    let mut parser = GeminiParser::new();
    let mut out = VecDeque::new();
    let payload = json!({
        "candidates": [{"content": {"parts": [{"text": "ok"}]}, "finishReason": "STOP"}],
        "usageMetadata": {
            "promptTokenCount": 10,
            "candidatesTokenCount": u64::MAX,
            "thoughtsTokenCount": 5
        }
    })
    .to_string();

    parser.parse(&payload, &mut out);
    parser.finish(&mut out);

    assert!(
        out.iter().any(|event| matches!(
            event,
            StreamEvent::TokenUsage {
                input_tokens: Some(10),
                output_tokens: Some(u64::MAX),
                ..
            }
        )),
        "expected saturated output_tokens=u64::MAX, got {out:?}"
    );
    assert!(
        out.iter()
            .any(|event| matches!(event, StreamEvent::TextDelta(text) if text == "ok")),
        "{out:?}"
    );
}

#[test]
fn anthropic_parser_closes_unterminated_block_when_index_is_reused() {
    use super::anthropic::AnthropicParser;
    use super::sse::WireParser;
    use std::collections::VecDeque;

    let mut parser = AnthropicParser::new("test-anthropic");
    let mut out = VecDeque::new();

    parser.parse(
        &json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "thinking", "thinking": "step 1"}
        })
        .to_string(),
        &mut out,
    );
    // Reuse index 0 for a text block without an intervening content_block_stop.
    parser.parse(
        &json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "text", "text": "answer"}
        })
        .to_string(),
        &mut out,
    );
    parser.parse(
        r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#,
        &mut out,
    );
    parser.parse(r#"{"type":"message_stop"}"#, &mut out);

    let thinking_end = out
        .iter()
        .position(|event| matches!(event, StreamEvent::ThinkingEnd))
        .expect("previous thinking block must close before index reuse");
    let text_delta = out
        .iter()
        .position(|event| matches!(event, StreamEvent::TextDelta(text) if text == "answer"))
        .expect("replacement text block must stream");
    assert!(
        thinking_end < text_delta,
        "ThinkingEnd must precede reused-index TextDelta: {out:?}"
    );
}

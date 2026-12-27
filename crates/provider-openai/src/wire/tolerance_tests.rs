//! Replies compatible servers really send, against the wires that are not Chat.

use super::pair_surrogates;
use crate::test_support::DEADLINE;
use crate::wire::anthropic::AnthropicParser;
use crate::wire::gemini::GeminiParser;
use crate::wire::responses::ResponsesParser;
use crate::wire::sse::{WireParser, WireSseStream};
use bytes::Bytes;
use futures::StreamExt;
use horon_agent_message_types::StreamEvent;
use serde_json::{Value, json};
use std::collections::HashSet;

/// What one body came to: the text, each call as id, name and arguments, and the
/// first error.
#[derive(Default, Debug)]
struct Reply {
    text: String,
    calls: Vec<(String, String, String)>,
    error: Option<String>,
    ended: bool,
}

async fn read(parser: impl WireParser, body: String) -> Reply {
    let chunks = futures::stream::iter([Ok::<_, reqwest::Error>(Bytes::from(body))]);
    let stream = WireSseStream::new(chunks, parser, "Test wire", None);
    let events: Vec<_> = tokio::time::timeout(DEADLINE, stream.collect())
        .await
        .expect("the body ends");
    let mut reply = Reply::default();
    for event in events {
        match event.expect("no transport error") {
            StreamEvent::TextDelta(text) => reply.text.push_str(&text),
            StreamEvent::ToolUseStart { id, name } => reply.calls.push((id, name, String::new())),
            StreamEvent::ToolInputDeltaFor { id, delta } => {
                let call = reply.calls.iter_mut().rev().find(|call| call.0 == id);
                call.expect("a started call").2.push_str(&delta);
            }
            StreamEvent::Error { message, .. } => {
                reply.error.get_or_insert(message);
            }
            StreamEvent::MessageEnd { .. } => reply.ended = true,
            _ => {}
        }
    }
    reply
}

fn sse(events: &[Value]) -> String {
    let frame = |event: &Value| match event.as_str() {
        Some(raw) => format!("data: {raw}\n\n"),
        None => format!("data: {event}\n\n"),
    };
    events.iter().map(frame).collect()
}

fn arguments(reply: &Reply) -> Vec<&str> {
    assert_eq!(reply.error, None);
    let ids: HashSet<_> = reply.calls.iter().map(|call| &call.0).collect();
    assert_eq!(ids.len(), reply.calls.len(), "{reply:?}");
    assert!(reply.calls.iter().all(|call| call.1 == "bash"), "{reply:?}");
    reply.calls.iter().map(|call| call.2.as_str()).collect()
}

#[tokio::test]
async fn a_reply_that_is_not_streamed_is_read_on_every_wire() {
    let message = json!({"type": "message", "stop_reason": "tool_use", "content": [
        {"type": "text", "text": "hi"}, {"type": "tool_use", "id": "a", "name": "bash", "input": {"n": 1}},
    ]});
    let reply = read(AnthropicParser::new("t"), message.to_string()).await;
    assert_eq!((reply.text.as_str(), arguments(&reply)), ("hi", vec![r#"{"n":1}"#]));
    assert!(reply.ended);

    let part = |part: Value| json!({"candidates": [{"content": {"parts": [part]}, "finishReason": "STOP"}]});
    let chunks = json!([
        part(json!({"text": "hi"})),
        part(json!({"functionCall": {"name": "bash", "args": {"n": 1}}}))
    ]);
    let reply = read(GeminiParser::new(), chunks.to_string()).await;
    assert_eq!((reply.text.as_str(), arguments(&reply)), ("hi", vec![r#"{"n":1}"#]));
    assert!(reply.ended);

    let response = json!({"status": "completed", "error": null, "output": [
        {"type": "message", "content": [{"type": "output_text", "text": "hi"}]},
        {"type": "function_call", "id": "f", "call_id": "c", "name": "bash", "arguments": "{\"n\":1}"},
    ]});
    let reply = read(ResponsesParser::new(), response.to_string()).await;
    assert_eq!((reply.text.as_str(), arguments(&reply)), ("hi", vec![r#"{"n":1}"#]));
    assert!(reply.ended);

    let page = "<html>\n<body>Sign in to the network</body></html>";
    for reply in [
        read(AnthropicParser::new("t"), page.to_string()).await,
        read(GeminiParser::new(), page.to_string()).await,
        read(ResponsesParser::new(), page.to_string()).await,
        read(
            GeminiParser::new(),
            r#"{"detail": "Sign in to the network"}"#.to_string(),
        )
        .await,
    ] {
        assert!(reply.error.expect("an error").contains("Sign in to the network"));
    }
}

#[tokio::test]
async fn calls_that_share_an_id_or_have_none_stay_apart() {
    let block = |index: u64, id: &str, n: u64| {
        let block = json!({"type": "tool_use", "id": id, "name": " bash", "input": {"n": n}});
        json!({"type": "content_block_start", "index": index, "content_block": block})
    };
    for id in ["", "same"] {
        let reply = read(
            AnthropicParser::new("t"),
            sse(&[block(0, id, 1), block(1, id, 2), json!({"type": "message_stop"})]),
        )
        .await;
        assert_eq!(arguments(&reply), [r#"{"n":1}"#, r#"{"n":2}"#]);

        let call = |name: &str, args: Value| json!({"functionCall": {"id": id, "name": name, "args": args}});
        let parts = json!([
            call("bash", json!({"n": 1})),
            call("default_api.bash", json!(r#"{"n":2}"#))
        ]);
        let chunk = json!({"error": null, "candidates": [{"content": {"parts": parts}, "finishReason": "STOP"}]});
        let reply = read(GeminiParser::new(), sse(&[chunk, json!("[DONE]")])).await;
        assert_eq!(arguments(&reply), [r#"{"n":1}"#, r#"{"n":2}"#]);
    }
}

#[tokio::test]
async fn what_only_the_finished_response_carries_is_read_once() {
    let call = |id: &str| json!({"type": "function_call", "id": id, "call_id": id, "name": "bash", "arguments": "{}"});
    let text = json!({"type": "message", "content": [{"type": "output_text", "text": "hi"}]});
    let completed = json!({"type": "response.completed", "response": {
        "status": "completed", "output": [text, call("one"), call("two")],
    }});
    let item = |kind: &str, item: Value| json!({"type": format!("response.output_item.{kind}"), "output_index": 1, "item": item});

    let streamed = [
        json!({"type": "response.output_text.delta", "delta": "hi"}),
        item("done", text.clone()),
        item("done", call("one")),
        completed.clone(),
    ];
    for body in [sse(&[completed]), sse(&streamed)] {
        let reply = read(ResponsesParser::new(), body).await;
        assert_eq!((reply.text.as_str(), arguments(&reply)), ("hi", vec!["{}", "{}"]));
    }

    let refusal = json!({"type": "message", "content": [{"type": "refusal", "refusal": "no"}]});
    let reply = read(ResponsesParser::new(), sse(&[item("done", refusal), json!("[DONE]")])).await;
    assert_eq!((reply.text.as_str(), reply.ended), ("no", true));
}

#[test]
fn only_half_of_a_split_character_is_replaced() {
    for (given, read) in [
        (r#""A\ud83d""#, "A\u{fffd}"),
        (r#""\uDE42B""#, "\u{fffd}B"),
        (r#""\ud83d\ude42""#, "🙂"),
        (r#""\ud83d\ud83d\ude42""#, "\u{fffd}🙂"),
        (r#""\\ud83d \ud7ff""#, "\\ud83d \u{d7ff}"),
    ] {
        let text: String = serde_json::from_str(&pair_surrogates(given)).expect(given);
        assert_eq!(text, read);
    }
    let unfinished = r#""\ud8"#;
    assert_eq!(pair_surrogates(unfinished), unfinished);
}

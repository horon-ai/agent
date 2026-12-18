//! The OpenAI Responses request body and the payloads a `responses` stream can
//! carry.
//!
//! Every stream test asserts the full ordered event list, because the order is
//! what the turn loop relies on: thinking closes before text, text closes before
//! a call, usage and the end come last.

use super::ResponsesParser;
use crate::wire::sse::WireParser;
use horon_agent_message_types::StreamEvent;
use serde_json::json;
use std::collections::VecDeque;
// ---------------------------------------------------------------------------
// Builders

// ---------------------------------------------------------------------------
// Event labels

/// One compact label per event, so a test can state the whole expected sequence.
fn labels(events: &[StreamEvent]) -> Vec<String> {
    events
        .iter()
        .map(|event| match event {
            StreamEvent::TextDelta(text) => format!("text:{text}"),
            StreamEvent::TextDone => "text-done".to_string(),
            StreamEvent::ToolUseStart { id, name } => format!("tool:{id}:{name}"),
            StreamEvent::ToolInputDeltaFor { id, delta } => format!("arg:{id}:{delta}"),
            StreamEvent::ToolUseEndFor { id } => format!("tool-end:{id}"),
            StreamEvent::ThinkingStart => "think".to_string(),
            StreamEvent::ThinkingDelta(delta) => format!("think:{delta}"),
            StreamEvent::ThinkingEnd => "think-end".to_string(),
            // The duration is wall-clock and is not part of the contract.
            StreamEvent::ThinkingDone { .. } => "think-done".to_string(),
            StreamEvent::TokenUsage { .. } => "usage".to_string(),
            StreamEvent::MessageEnd { stop_reason } => format!("end:{stop_reason:?}"),
            StreamEvent::Error { message, .. } => format!("error:{message}"),
            _ => "other".to_string(),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Request body

// ---------------------------------------------------------------------------
// Tool parameter schemas with root alternatives (#596)

// ---------------------------------------------------------------------------
// Stream events

#[test]
fn an_inconsistent_argument_snapshot_ends_the_stream() {
    let mut parser = ResponsesParser::new();
    let mut out = VecDeque::new();
    parser.parse(
        &json!({
            "type": "response.function_call_arguments.delta",
            "output_index": 1,
            "item_id": "fc_1",
            "call_id": "call_1",
            "name": "bash",
            "delta": "{\"command\":\"ls\"}"
        })
        .to_string(),
        &mut out,
    );
    // A done snapshot that disagrees with what was already streamed.
    parser.parse(
        &json!({
            "type": "response.function_call_arguments.done",
            "output_index": 1,
            "item_id": "fc_1",
            "arguments": "{\"command\":\"rm\"}"
        })
        .to_string(),
        &mut out,
    );
    parser.parse(
        &json!({ "type": "response.output_text.delta", "delta": "after" }).to_string(),
        &mut out,
    );
    parser.finish(&mut out);

    // The partial call is left open in the list only because the error ended the
    // read; nothing after it may arrive.
    assert_eq!(
        labels(out.make_contiguous()),
        vec![
            "tool:call_1:bash",
            "arg:call_1:{\"command\":\"ls\"}",
            "error:OpenAI tool argument snapshot differs from streamed arguments",
        ]
    );
}

// ---------------------------------------------------------------------------
// Through the shared SSE stream

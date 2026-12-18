use super::*;
use futures::{FutureExt, StreamExt, channel::mpsc};
use serde_json::json;

type Sender = mpsc::UnboundedSender<Result<Bytes, reqwest::Error>>;

fn stream() -> (Sender, OpenAIResponsesStream) {
    let (tx, rx) = mpsc::unbounded();
    (tx, OpenAIResponsesStream::new(rx))
}

fn send(tx: &Sender, event: Value) {
    tx.unbounded_send(Ok(Bytes::from(format!("data: {event}\n\n"))))
        .unwrap();
}

fn next(stream: &mut OpenAIResponsesStream) -> StreamEvent {
    // The upstream connection remains open, with no later event supplied. A
    // buffering parser returns Pending here instead of passing this assertion.
    stream
        .next()
        .now_or_never()
        .expect("event must be visible now")
        .expect("stream remains open")
        .expect("valid stream event")
}

fn idle(stream: &mut OpenAIResponsesStream) {
    assert!(stream.next().now_or_never().is_none());
}

fn added(tx: &Sender, id: &str, name: &str) {
    send(
        tx,
        json!({"type":"response.output_item.added", "item": {
            "type":"function_call", "id":id, "call_id":format!("call_{id}"),
            "name":name, "arguments":""
        }}),
    );
}

fn delta(tx: &Sender, id: &str, fragment: &str) {
    send(
        tx,
        json!({"type":"response.function_call_arguments.delta", "item_id":id, "delta":fragment}),
    );
}

fn done(tx: &Sender, id: &str, arguments: &str) {
    send(
        tx,
        json!({"type":"response.function_call_arguments.done", "item_id":id, "arguments":arguments}),
    );
}

fn assert_start(stream: &mut OpenAIResponsesStream, id: &str, name: &str) {
    assert!(
        matches!(next(stream), StreamEvent::ToolUseStart { id: actual_id, name: actual_name }
        if actual_id == format!("call_{id}") && actual_name == name)
    );
}

fn assert_delta(stream: &mut OpenAIResponsesStream, id: &str, expected: &str) {
    assert!(
        matches!(next(stream), StreamEvent::ToolInputDeltaFor { id: actual_id, delta }
        if actual_id == format!("call_{id}") && delta == expected)
    );
}

fn assert_end(stream: &mut OpenAIResponsesStream, id: &str) {
    assert!(matches!(next(stream), StreamEvent::ToolUseEndFor { id: actual_id }
        if actual_id == format!("call_{id}")));
}

#[test]
fn stalled_first_call_does_not_block_other_names_arguments_or_completion() {
    let (tx, mut stream) = stream();
    added(&tx, "a", "read");
    assert_start(&mut stream, "a", "read");
    idle(&mut stream);
    added(&tx, "b", "bash");
    assert_start(&mut stream, "b", "bash");
    idle(&mut stream);
    delta(&tx, "b", "{\"command\":");
    assert_delta(&mut stream, "b", "{\"command\":");
    added(&tx, "c", "ls");
    assert_start(&mut stream, "c", "ls");
    idle(&mut stream);
    delta(&tx, "a", "{\"path\":");
    assert_delta(&mut stream, "a", "{\"path\":");
    done(&tx, "c", "");
    assert_delta(&mut stream, "c", "{}");
    assert_end(&mut stream, "c");
    done(&tx, "b", "{\"command\":\"pwd\"}");
    assert_delta(&mut stream, "b", "\"pwd\"}");
    assert_end(&mut stream, "b");
    idle(&mut stream);
    done(&tx, "a", "{\"path\":\"README.md\"}");
    assert_delta(&mut stream, "a", "\"README.md\"}");
    assert_end(&mut stream, "a");
    idle(&mut stream);
}

#[test]
fn tool_call_example_stays_text_while_a_native_call_is_open() {
    let (tx, mut stream) = stream();
    added(&tx, "a", "read");
    assert_start(&mut stream, "a", "read");
    let example = "Example: `to=functions.read {\"file_path\":\"example.txt\"}`";
    send(&tx, json!({"type":"response.output_text.delta", "delta":example}));
    assert!(matches!(next(&mut stream), StreamEvent::TextDelta(text) if text == example));
    done(&tx, "a", "{}");
    assert_delta(&mut stream, "a", "{}");
    assert_end(&mut stream, "a");
    idle(&mut stream);
}

/// One scripted turn covering every family the parser routes: text, reasoning, a streamed
/// tool call with a done snapshot, a message boundary, usage and both terminal markers.
fn scripted_json_frames() -> Vec<String> {
    [
        json!({"type":"response.created","response":{"id":"resp_1"}}),
        json!({"type":"response.reasoning_summary_text.delta","delta":"thinking"}),
        json!({"type":"response.output_text.delta","delta":"The cause is "}),
        json!({"type":"response.output_text.delta","delta":"안녕 "}),
        json!({"type":"response.output_text.delta","delta":"the retry loop."}),
        json!({"type":"response.output_item.done","item":{"type":"message",
            "content":[{"type":"output_text","text":"The cause is 안녕 the retry loop."}]}}),
        json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call",
            "id":"fc_1","call_id":"call_1","name":"bash","arguments":""}}),
        json!({"type":"response.function_call_arguments.delta","output_index":1,"item_id":"fc_1",
            "delta":"{\"command\":"}),
        json!({"type":"response.function_call_arguments.delta","output_index":1,"item_id":"fc_1",
            "delta":"\"pwd\"}"}),
        json!({"type":"response.function_call_arguments.done","output_index":1,"item_id":"fc_1",
            "arguments":"{\"command\":\"pwd\"}"}),
        json!({"type":"response.output_item.done","output_index":1,"item":{"type":"function_call",
            "id":"fc_1","call_id":"call_1","name":"bash","arguments":"{\"command\":\"pwd\"}"}}),
        json!({"type":"response.completed","response":{"status":"completed",
            "usage":{"input_tokens":10,"output_tokens":5}}}),
    ]
    .into_iter()
    .map(|frame| frame.to_string())
    .collect()
}

fn scripted_sse() -> String {
    let mut sse: String = scripted_json_frames()
        .into_iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect();
    sse.push_str("data: [DONE]\n\n");
    sse
}

/// Replay raw SSE text through the real stream in fixed-size chunks, splitting the bytes
/// exactly where a socket would, and collect every event the parser yields.
fn replay_in_chunks(sse: &str, chunk: usize) -> Vec<StreamEvent> {
    let (tx, mut stream) = stream();
    let mut events = Vec::new();
    for piece in sse.as_bytes().chunks(chunk) {
        tx.unbounded_send(Ok(Bytes::copy_from_slice(piece))).unwrap();
        while let Some(Some(Ok(event))) = stream.next().now_or_never() {
            events.push(event);
        }
    }
    drop(tx);
    while let Some(Some(Ok(event))) = stream.next().now_or_never() {
        events.push(event);
    }
    events
}

fn event_trace(events: &[StreamEvent]) -> Vec<String> {
    events.iter().map(|event| format!("{event:?}")).collect()
}

#[test]
fn chunked_replay_yields_the_same_events_at_every_chunk_size() {
    let sse = scripted_sse();
    let baseline = replay_in_chunks(&sse, 4096);
    assert!(!baseline.is_empty(), "the scripted turn must produce events");
    let baseline_trace = event_trace(&baseline);
    println!(
        "chunk=4096 events={} parses={} trace={baseline_trace:?}",
        baseline.len(),
        scripted_json_frames().len()
    );
    for chunk in [1, 7, 64] {
        let before = sse_json_parse_count();
        let events = replay_in_chunks(&sse, chunk);
        let parses = sse_json_parse_count() - before;
        println!(
            "chunk={chunk} events={} parses={parses} trace={:?}",
            events.len(),
            event_trace(&events)
        );
        assert_eq!(
            event_trace(&events),
            baseline_trace,
            "chunk size {chunk} changed the event sequence or its order"
        );
        assert_eq!(
            parses,
            scripted_json_frames().len() as u64,
            "chunk size {chunk} must still parse each payload once"
        );
    }
}

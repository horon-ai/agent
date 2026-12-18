use super::*;

#[test]
fn tool_done_carries_the_verdict_the_daemon_stored() {
    let mut state = state_with_session();
    let event = json!({"type":"tool_done","id":"call-1","name":"bash","output":"ok","verdict":"rejected"});
    let frames = state.legacy_event_to_api(&event);
    let encoded = serde_json::to_value(&frames[0].event).unwrap();
    assert_eq!(
        encoded["verdict"], "rejected",
        "the bridge copies the stored verdict instead of re-deriving it: {encoded}"
    );
    // A call no layer judged keeps the field absent rather than inventing one.
    let event = json!({"type":"tool_done","id":"call-2","name":"bash","output":"ok"});
    let frames = state.legacy_event_to_api(&event);
    let encoded = serde_json::to_value(&frames[0].event).unwrap();
    assert!(encoded.get("verdict").is_none(), "no layer judged this call: {encoded}");
}

#[test]
fn provider_native_web_search_reaches_sdk_as_tool_events_without_tool_call() {
    // The agent renders a provider-executed search (Anthropic `srvtoolu_*`,
    // OpenAI `ws_*`) as a normal tool row. SDK clients must see the full
    // start/input/exec/done sequence and never a `tool_call` to answer.
    let mut state = state_with_session();
    let mut frames = Vec::new();
    for event in [
        json!({"type":"tool_start","id":"srvtoolu_1","name":"web_search"}),
        json!({"type":"tool_input","id":"srvtoolu_1","delta":"{\"query\":\"rust news\"}"}),
        json!({"type":"tool_exec","id":"srvtoolu_1","name":"web_search"}),
        json!({"type":"tool_done","id":"srvtoolu_1","name":"web_search",
            "output":"Rust Blog - https://blog.rust-lang.org/"}),
    ] {
        frames.extend(state.legacy_event_to_api(&event));
    }
    let events: Vec<_> = frames.iter().map(|frame| &frame.event).collect();
    assert!(matches!(
        events.as_slice(),
        [
            ApiEvent::ToolStart { call_id: a, name: n1, .. },
            ApiEvent::ToolInputDelta { call_id: b, delta, .. },
            ApiEvent::ToolExec { call_id: c, .. },
            ApiEvent::ToolDone { call_id: d, name: n2, output, error: None, .. },
        ] if [a, b, c, d].iter().all(|id| *id == "srvtoolu_1")
            && n1 == "web_search" && n2 == "web_search"
            && delta.contains("rust news")
            && output.contains("https://blog.rust-lang.org/")
    ));
}

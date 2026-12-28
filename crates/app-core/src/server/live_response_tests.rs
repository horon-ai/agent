use super::*;
use crate::message::ToolCall;

fn text(text: &str) -> ServerEvent {
    ServerEvent::TextDelta { text: text.into() }
}

fn call(id: &str) -> [ServerEvent; 3] {
    [
        ServerEvent::ToolStart {
            id: id.into(),
            name: "bash".into(),
        },
        ServerEvent::ToolInput {
            id: Some(id.into()),
            delta: "{\"command\":".into(),
        },
        ServerEvent::ToolInput {
            id: None,
            delta: "\"ls\"}".into(),
        },
    ]
}

fn exec(id: &str) -> ServerEvent {
    ServerEvent::ToolExec {
        id: id.into(),
        name: "bash".into(),
    }
}

fn end() -> ServerEvent {
    ServerEvent::MessageEnd { stop_reason: None }
}

fn row(role: &str, content: &str, tool: Option<&str>) -> HistoryMessage {
    HistoryMessage {
        response_stats: None,
        message_id: None,
        turn_start: false,
        role: role.into(),
        content: content.into(),
        tool_calls: None,
        tool_data: tool.map(|id| ToolCall {
            id: id.into(),
            name: "bash".into(),
            ..ToolCall::default()
        }),
        verdict: None,
        is_error: None,
    }
}

/// What a client that attaches after `events` gets on top of `history`, as JSON.
fn shown(session: &str, events: &[ServerEvent], history: &[HistoryMessage]) -> Vec<String> {
    running().remove(session);
    for event in events {
        record(session, event);
    }
    let live = running().get(session).cloned().unwrap_or_default();
    live.events_after(history)
        .iter()
        .map(|event| match event {
            ServerEvent::TextDelta { text } => format!("text {text}"),
            ServerEvent::ReasoningDelta { text } => format!("reasoning {text}"),
            ServerEvent::ToolStart { id, .. } => format!("start {id}"),
            ServerEvent::ToolInput { delta, .. } => format!("input {delta}"),
            ServerEvent::ToolExec { id, .. } => format!("exec {id}"),
            ServerEvent::MessageEnd { .. } => "end".to_string(),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn an_answer_that_is_still_written_is_shown_from_its_beginning() {
    let question = [row("user", "hi", None)];
    let thought = ServerEvent::ReasoningDelta { text: "hm".into() };
    let events = [thought, text("Hel"), text("lo")];
    assert_eq!(shown("live-text", &events, &question), ["reasoning hm", "text Hello"]);

    let replaced = ServerEvent::TextReplace { text: "Hey".into() };
    let events = [text("Hello"), replaced, text(" you")];
    assert_eq!(shown("live-text", &events, &question), ["text Hey you"]);

    let retried = ServerEvent::RetryRollback { attempt: 1, max: 3 };
    assert_eq!(
        shown("live-text", &[text("Hel"), retried, text("Hi")], &question),
        ["text Hi"]
    );
}

#[test]
fn a_running_call_is_shown_with_its_arguments_and_a_stored_part_only_once() {
    let mut events = vec![text("I look")];
    events.extend(call("c1"));
    events.extend([exec("c1"), end()]);
    let running_call = ["start c1", "input {\"command\":\"ls\"}", "exec c1", "end"];

    // The daemon stores the message before its tools run, without the call's row.
    let stored = [row("user", "hi", None), row("assistant", "I look", None)];
    assert_eq!(shown("live-call", &events, &stored), running_call);
    let not_stored = shown("live-call", &events, &stored[..1]);
    assert_eq!(not_stored[0], "text I look");
    assert_eq!(not_stored[1..], running_call);

    let finished = [stored[0].clone(), stored[1].clone(), row("tool", "a", Some("c1"))];
    assert!(shown("live-call", &events, &finished).is_empty());
}

#[test]
fn only_the_running_response_is_shown() {
    let mut events = vec![text("first"), end(), text("second")];
    assert_eq!(shown("live-last", &events, &[]), ["text second"]);
    events.push(ServerEvent::Done { id: 1 });
    assert!(shown("live-last", &events, &[]).is_empty());
}

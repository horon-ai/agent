//! Background work as an ACP v2 editor sees it (plan row 6): the lifetime
//! events, the live list, and the terminal cancel.
//!
//! Every test drives the real request loop over a socket, so the order the
//! events arrive in is the order the editor's mapper would receive them:
//! `background_work{started}` before the call's `tool_done`, live output
//! deltas while the command runs, and the outcome after them.

use super::acp_v2_events::{Harness, is_idle};
use super::*;
use crate::protocol::BackgroundWorkEvent;
use serde_json::json;

const DEADLINE: Duration = Duration::from_secs(30);

/// A command that prints, waits, and prints again: one delta can be reported
/// before the end, and the end carries the exit code.
const SPLIT_COMMAND: &str = "printf a; sleep 1; printf b";

fn background_events(events: &[ServerEvent]) -> Vec<&BackgroundWorkEvent> {
    events
        .iter()
        .filter_map(|event| match event {
            ServerEvent::BackgroundWork(work) => Some(work),
            _ => None,
        })
        .collect()
}

fn deltas_for<'a>(events: &'a [ServerEvent], call_id: &str) -> Vec<&'a ServerEvent> {
    events
        .iter()
        .filter(|event| matches!(event, ServerEvent::ToolOutputDelta { id, .. } if id == call_id))
        .collect()
}

fn position_of(events: &[ServerEvent], matches: impl Fn(&ServerEvent) -> bool, what: &str) -> usize {
    events
        .iter()
        .position(matches)
        .unwrap_or_else(|| panic!("{what} is missing from {events:#?}"))
}

/// QA happy: a background shell reports its start before the call's own result,
/// forwards what it prints, and reports completing with exit code 0.
#[tokio::test]
async fn background_bash_reports_start_output_and_completion() {
    let h = Harness::new();
    let mut editor = h.connect_v2(None, false).await;
    h.provider.push_tool_call(
        "call-bg",
        "bash",
        json!({"command": SPLIT_COMMAND, "run_in_background": true, "notify": false, "intent": "qa"}),
    );
    editor
        .send(json!({"type": "message", "id": 10, "content": "run it in the background"}))
        .await;

    let mut events = editor.until(is_idle).await;
    // The completion is published after the turn's idle state, so it needs its
    // own wait rather than the turn's deadline.
    if !background_events(&events).iter().any(|work| work.state == "completed") {
        let completed = tokio::time::timeout(
            DEADLINE,
            editor.until(|event| matches!(event, ServerEvent::BackgroundWork(work) if work.state == "completed")),
        )
        .await
        .expect("the completion is reported");
        events.extend(completed);
    }

    let started = position_of(
        &events,
        |event| matches!(event, ServerEvent::BackgroundWork(work) if work.state == "started"),
        "the started event",
    );
    let done = position_of(
        &events,
        |event| matches!(event, ServerEvent::ToolDone { id, .. } if id == "call-bg"),
        "the call's tool_done",
    );
    let completed = position_of(
        &events,
        |event| matches!(event, ServerEvent::BackgroundWork(work) if work.state == "completed"),
        "the completed event",
    );
    assert!(
        started < done,
        "the editor hears the work started before the call finished: {events:#?}"
    );
    let ServerEvent::BackgroundWork(work) = &events[started] else {
        unreachable!()
    };
    assert_eq!(work.call_id, "call-bg");
    assert_eq!(work.kind, "terminal");
    assert_eq!(work.command.as_deref(), Some(SPLIT_COMMAND));
    assert!(work.cwd.is_some(), "the terminal names the directory it ran in");

    let deltas = deltas_for(&events, "call-bg");
    assert!(
        !deltas.is_empty(),
        "the output the command printed while it ran is forwarded: {events:#?}"
    );
    for delta in &deltas {
        let ServerEvent::ToolOutputDelta { data, .. } = delta else {
            unreachable!()
        };
        assert!(!data.is_empty(), "a forwarded delta carries bytes: {events:#?}");
    }

    assert!(
        done < completed,
        "the outcome follows the call and its output: {events:#?}"
    );
    let ServerEvent::BackgroundWork(work) = &events[completed] else {
        unreachable!()
    };
    assert_eq!(work.state, "completed");
    assert_eq!(work.exit_code, Some(0));
    assert!(work.output.is_some(), "the outcome carries the output snapshot");

    h.close(vec![editor]).await;
}

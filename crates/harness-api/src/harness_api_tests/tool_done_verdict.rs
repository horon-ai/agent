//! The harness API `tool_done` carries the stored verdict (protocol 1.19).
//!
//! The field is additive: a call no layer judged serializes exactly as it did
//! before the field existed, and a client that predates it decodes the frame.

use crate::*;

#[test]
fn tool_done_with_a_verdict_round_trips_the_wire_name() {
    let event = ApiEvent::ToolDone {
        session_id: "s1".into(),
        call_id: "call-1".into(),
        name: "bash".into(),
        output: "denied".into(),
        error: Some("denied".into()),
        verdict: Some(horon_agent_tool_types::ToolVerdict::Rejected),
    };
    let json = serde_json::to_string(&event).unwrap();
    assert_eq!(
        json,
        r#"{"ev":"tool_done","session_id":"s1","call_id":"call-1","name":"bash","output":"denied","error":"denied","verdict":"rejected"}"#
    );
    let ApiEvent::ToolDone { verdict, .. } = serde_json::from_str(&json).unwrap() else {
        panic!("expected tool_done");
    };
    assert_eq!(verdict, Some(horon_agent_tool_types::ToolVerdict::Rejected));
}

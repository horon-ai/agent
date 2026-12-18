//! IS-6 to IS-11 for the v2 session update mapper. Every frame a test maps is
//! validated against the vendored `schema-v2.0.0-alpha.16` and checked for v1-only
//! shapes.

use super::mapper::{V2Mapper, config_option_update};
use super::tests::assert_update_matches;
use crate::protocol::ServerEvent;
use serde_json::{Value, json};
use std::path::PathBuf;

const CWD: &str = "/work";

fn mapper() -> V2Mapper {
    V2Mapper::new("m1", Some(PathBuf::from(CWD)))
}

/// A v1-only variant or field anywhere in `frame`.
fn v1_only(frame: &Value) -> Option<String> {
    if let Some(kind) = frame.get("sessionUpdate").and_then(Value::as_str)
        && ["tool_call", "plan", "current_mode_update"].contains(&kind)
    {
        return Some(format!("variant {kind}"));
    }
    match frame {
        Value::Object(object) => object.iter().find_map(|(key, value)| {
            if key == "oldText" || key == "newText" {
                Some(format!("field {key}"))
            } else {
                v1_only(value)
            }
        }),
        Value::Array(items) => items.iter().find_map(v1_only),
        _ => None,
    }
}

#[track_caller]
fn check(frames: &[Value]) {
    for frame in frames {
        assert_update_matches(frame);
        assert_eq!(v1_only(frame), None, "{frame}");
    }
}

#[track_caller]
fn map(mapper: &mut V2Mapper, event: Value) -> Vec<Value> {
    let event: ServerEvent = serde_json::from_value(event.clone()).unwrap_or_else(|err| panic!("{event}: {err}"));
    let frames = mapper.map_event(event);
    check(&frames);
    frames
}

#[track_caller]
fn map_all(mapper: &mut V2Mapper, events: &[Value]) -> Vec<Value> {
    events.iter().flat_map(|event| map(mapper, event.clone())).collect()
}

#[track_caller]
fn end(mapper: &mut V2Mapper, stop_reason: &str) -> Vec<Value> {
    let frames = mapper.run_ended(Some(stop_reason));
    check(&frames);
    frames
}

fn text(delta: &str) -> Value {
    json!({"type":"text_delta","text":delta})
}

fn thought(delta: &str) -> Value {
    json!({"type":"reasoning_delta","text":delta})
}

fn start(id: &str, name: &str) -> Value {
    json!({"type":"tool_start","id":id,"name":name})
}

fn input(id: &str, input: &Value) -> Value {
    json!({"type":"tool_input","id":id,"delta":input.to_string()})
}

fn exec(id: &str, name: &str) -> Value {
    json!({"type":"tool_exec","id":id,"name":name})
}

fn done(id: &str, name: &str, output: &str) -> Value {
    json!({"type":"tool_done","id":id,"name":name,"output":output})
}

fn exit(id: &str, code: i32) -> Value {
    json!({"type":"tool_exit","id":id,"exit_code":code})
}

/// A whole tool round: start, input, exec, done.
fn round(id: &str, name: &str, args: &Value, output: &str) -> Vec<Value> {
    vec![start(id, name), input(id, args), exec(id, name), done(id, name, output)]
}

fn of_kind<'a>(frames: &'a [Value], kind: &str) -> Vec<&'a Value> {
    frames.iter().filter(|frame| frame["sessionUpdate"] == kind).collect()
}

#[test]
fn no_v1_only_variants() {
    let mut mapper = mapper();
    let mut events = vec![thought("t"), text("a")];
    events.extend(round(
        "e",
        "edit",
        &json!({"file_path":"/work/x","old_string":"o","new_string":"n"}),
        "ok",
    ));
    events.insert(
        5,
        json!({"type":"tool_diff","id":"e","diffs":[{"path":"x","old_text":"o\n","new_text":"n\n"}]}),
    );
    events.extend(round("b", "bash", &json!({"command":"echo hi"}), "hi\n"));
    events.extend([
        exit("b", 0),
        json!({"type":"text_replace","text":"a"}),
        json!({"type":"text_suffix_replace","old_text":"a","new_text":"b"}),
        json!({"type":"plan_updated","entries":[{"content":"c","priority":"low","status":"pending"}]}),
        json!({"type":"compaction","trigger":"background"}),
        json!({"type":"provider_guardrail","message":"refused"}),
        json!({"type":"turn_stopped","reason":"failure","message":"boom"}),
        json!({"type":"notification","from_session":"s2",
            "notification_type":{"kind":"message"},"message":"hello"}),
        json!({"type":"session_renamed","session_id":"s1","display_title":"Title"}),
        json!({"type":"generated_image","id":"img","path":"/work/i.png","output_format":"png"}),
        start("open", "write"),
    ]);
    let mut frames = map_all(&mut mapper, &events);
    frames.extend(end(&mut mapper, "cancelled"));
    let kinds: std::collections::BTreeSet<&str> = frames
        .iter()
        .map(|frame| frame["sessionUpdate"].as_str().unwrap())
        .collect();
    for expected in [
        "agent_thought_chunk",
        "agent_message_chunk",
        "agent_message",
        "tool_call_update",
        "tool_call_content_chunk",
        "terminal_update",
        "plan_update",
        "compaction_update",
        "notice",
        "session_info_update",
    ] {
        assert!(kinds.contains(expected), "{expected} missing from {kinds:?}");
    }
    let compaction = of_kind(&frames, "compaction_update")[0];
    assert_eq!(
        compaction,
        &json!({"sessionUpdate":"compaction_update","compactionId":"m1:c1","status":"completed"})
    );
    let notices: Vec<(&str, &str)> = of_kind(&frames, "notice")
        .iter()
        .map(|notice| (notice["severity"].as_str().unwrap(), notice["title"].as_str().unwrap()))
        .collect();
    assert_eq!(notices, [("warning", "refused"), ("error", "boom"), ("info", "hello")]);

    let update = config_option_update(
        &[json!({"id":"mode","name":"Mode","type":"select","currentValue":"code",
        "options":[{"value":"code","name":"Code"}]})],
    );
    check(std::slice::from_ref(&update));
    assert_eq!(update["configOptions"][0]["configId"], "mode");
}

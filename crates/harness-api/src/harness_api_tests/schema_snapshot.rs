//! Schema snapshot tests: fail if the wire shape changes accidentally.

use crate::*;

#[path = "typescript_variant.rs"]
mod typescript_variant;
use typescript_variant::sdk_variant_block;

#[test]
fn minor_fourteen_requests_are_additive_and_keep_legacy_goldens() {
    let legacy_ask = r#"{"v":1,"id":4,"req":"ask_response","session_id":"s1","ask_id":"a1","answers":[{"question_id":"q1","selected":["Fast"]}]}"#;
    let decoded: ClientFrame = serde_json::from_str(legacy_ask).unwrap();
    assert!(
        matches!(&decoded.request, ApiRequest::AskResponse { answer_id: None, ask_id, .. } if ask_id == "a1"),
        "{decoded:?}"
    );
    assert_eq!(serde_json::to_string(&decoded).unwrap(), legacy_ask);

    let hello = ClientFrame::new(
        1,
        ApiRequest::Hello {
            min_version: API_VERSION_MAJOR,
            max_version: API_VERSION_MAJOR,
            client: "legacy/1".into(),
            supports_user_response: false,
            supports_ask_requests: false,
            supports_permission_requests: false,
            event_capabilities: Vec::new(),
            a2ui: None,
        },
    );
    assert_eq!(
        serde_json::to_string(&hello).unwrap(),
        r#"{"v":1,"id":1,"req":"hello","min_version":1,"max_version":1,"client":"legacy/1"}"#,
        "the handshake must not gain fields a legacy server would reject"
    );

    let requests = [
        ApiRequest::GetRuntimeState {
            session_id: "s1".into(),
        },
        ApiRequest::ApplyControl {
            session_id: "s1".into(),
            operation_id: "op-1".into(),
            action: "cancel_input".into(),
            args: Some(serde_json::json!({"input_id": "i1"})),
        },
        ApiRequest::GetControlReceipt {
            session_id: "s1".into(),
            operation_id: "op-1".into(),
        },
        ApiRequest::GetSnapshot {
            session_id: "s1".into(),
            tail: Some(20),
            max_bytes: Some(262_144),
        },
        ApiRequest::AskResponse {
            session_id: "s1".into(),
            ask_id: "a1".into(),
            answers: vec![AskSelection {
                question_id: "q1".into(),
                selected: vec!["Fast".into()],
            }],
            answer_id: Some("answer-1".into()),
        },
    ];
    for request in requests {
        let frame = ClientFrame::new(9, request);
        let json = serde_json::to_string(&frame).unwrap();
        let back: ClientFrame = serde_json::from_str(&json).unwrap();
        assert_eq!(frame, back, "round trip: {json}");
    }

    let minimal: ClientFrame =
        serde_json::from_str(r#"{"v":1,"id":9,"req":"get_snapshot","session_id":"s1"}"#).unwrap();
    assert_eq!(
        minimal.request,
        ApiRequest::GetSnapshot {
            session_id: "s1".into(),
            tail: None,
            max_bytes: None,
        },
        "an omitted tail keeps its default rather than a fabricated budget"
    );
}

#[test]
fn client_frame_wire_shape() {
    let frame = ClientFrame::new(
        7,
        ApiRequest::SendMessage {
            session_id: "s1".into(),
            content: "hi".into(),
            images: vec![],
            system_reminder: None,
            no_reply: false,
            expected_run_id: None,
        },
    );
    let json = serde_json::to_string(&frame).unwrap();
    assert_eq!(
        json,
        r#"{"v":1,"id":7,"req":"send_message","session_id":"s1","content":"hi"}"#
    );
}

#[test]
fn soft_interrupt_ids_requests_and_events_wire_shape() {
    let frame = ClientFrame::new(
        12,
        ApiRequest::SoftInterrupt {
            session_id: "s1".into(),
            content: "steer".into(),
            images: vec![],
            urgent: false,
            client_id: Some("f1".into()),
        },
    );
    assert_eq!(
        serde_json::to_string(&frame).unwrap(),
        r#"{"v":1,"id":12,"req":"soft_interrupt","session_id":"s1","content":"steer","urgent":false,"client_id":"f1"}"#
    );

    // Unfiltered cancel keeps the legacy shape; the filter is additive.
    let all: ClientFrame =
        serde_json::from_str(r#"{"v":1,"id":13,"req":"cancel_soft_interrupts","session_id":"s1"}"#).unwrap();
    assert_eq!(
        all.request,
        ApiRequest::CancelSoftInterrupts {
            session_id: "s1".into(),
            client_ids: None
        }
    );
    let some = ClientFrame::new(
        14,
        ApiRequest::CancelSoftInterrupts {
            session_id: "s1".into(),
            client_ids: Some(vec!["f1".into()]),
        },
    );
    assert_eq!(
        serde_json::to_string(&some).unwrap(),
        r#"{"v":1,"id":14,"req":"cancel_soft_interrupts","session_id":"s1","client_ids":["f1"]}"#
    );

    let injected = ServerFrame::event(ApiEvent::SoftInterruptInjected {
        session_id: "s1".into(),
        client_ids: vec!["f1".into(), "f2".into()],
        point: "D".into(),
        tools_skipped: None,
        notice: None,
        display_role: None,
        text: None,
    });
    assert_eq!(
        serde_json::to_string(&injected).unwrap(),
        r#"{"v":1,"ev":"soft_interrupt_injected","session_id":"s1","client_ids":["f1","f2"],"point":"D"}"#
    );

    let cancelled = ServerFrame::reply(
        14,
        ApiEvent::SoftInterruptsCancelled {
            cancelled: vec!["f1".into()],
            not_queued: vec![],
        },
    );
    assert_eq!(
        serde_json::to_string(&cancelled).unwrap(),
        r#"{"v":1,"reply_to":14,"ev":"soft_interrupts_cancelled","cancelled":["f1"],"not_queued":[]}"#
    );

    let moved = ServerFrame::reply(
        15,
        ApiEvent::BackgroundToolResult {
            moved: true,
            tool_call_id: Some("call_1".into()),
            tool_name: Some("bash".into()),
        },
    );
    assert_eq!(
        serde_json::to_string(&moved).unwrap(),
        r#"{"v":1,"reply_to":15,"ev":"background_tool_result","moved":true,"tool_call_id":"call_1","tool_name":"bash"}"#
    );

    // A turn with nothing left queued keeps the legacy `turn_done` shape.
    let done = ServerFrame::event(ApiEvent::TurnDone {
        session_id: "s1".into(),
        pending_soft_interrupts: None,
        message_pending: false,
    });
    assert_eq!(
        serde_json::to_string(&done).unwrap(),
        r#"{"v":1,"ev":"turn_done","session_id":"s1"}"#
    );
}

/// The cap is one exact number on this side too, and the structural gate reads
/// it. The client refuses a frame the bridge would accept if the two constants
/// drift, so the boundary is measured here and printed for
/// `scripts/perf/check_structural.py` rather than trusted.
#[test]
fn read_frame_cap_is_exact_and_reported_to_the_structural_gate() {
    let cap = MAX_FRAME_BYTES as usize;
    let prefix = r#"{"v":1,"ev":"text_delta","session_id":"s1","message_id":"m1","text":""#;
    let suffix = "\"}\n";
    let mut accepted = String::with_capacity(cap);
    accepted.push_str(prefix);
    accepted.push_str(&"B".repeat(cap - prefix.len() - suffix.len()));
    accepted.push_str(suffix);
    assert_eq!(accepted.len(), cap, "the accepted frame must sit exactly at the cap");
    let mut reader = std::io::BufReader::new(accepted.as_bytes());
    let frame: ServerFrame = read_frame(&mut reader).expect("a frame of exactly the cap is legitimate");
    match frame.event {
        ApiEvent::TextDelta { ref text, .. } => assert_eq!(text.len(), cap - prefix.len() - suffix.len()),
        ref other => panic!("unexpected event: {other:?}"),
    }

    let mut rejected = String::with_capacity(cap + 1);
    rejected.push_str(&"B".repeat(cap));
    rejected.push('\n');
    assert_eq!(
        rejected.len(),
        cap + 1,
        "the refused frame must be one byte above the cap"
    );
    let mut reader = std::io::BufReader::new(rejected.as_bytes());
    let error = read_frame::<_, ServerFrame>(&mut reader).expect_err("one byte past the cap must be refused");
    assert!(
        matches!(error, FrameError::FrameTooLarge { limit } if limit == MAX_FRAME_BYTES),
        "{error:?}"
    );

    println!(
        "STRUCTURAL_PERF section=frame source=sdk max_frame_bytes={MAX_FRAME_BYTES} \
         accepted_frame_bytes={} rejected_frame_bytes={}",
        accepted.len(),
        rejected.len()
    );
}

/// The TypeScript SDK mirrors these enums by hand, so a variant added here
/// without a matching entry in `packages/sdk/typescript/src/protocol.ts` silently
/// leaves every JS client unable to name the new frame. Checking from the
/// Rust side means the guard runs in the normal `cargo test` suite, where
/// the change is actually being made, rather than only in the SDK's own
/// Node tests which a Rust-only contributor never runs.
#[test]
fn typescript_sdk_lists_every_variant() {
    let Some(sdk) = sdk_protocol_source() else {
        // Absent in vendored/packaged builds: nothing to check.
        return;
    };
    for (file, enum_name) in [("requests.rs", "ApiRequest"), ("events.rs", "ApiEvent")] {
        for variant in enum_variants(file, enum_name) {
            assert!(
                sdk.contains(&format!("\"{variant}\"")),
                "{enum_name}::{variant} is missing from packages/sdk/typescript/src/protocol.ts; \
                 add it to the union and to KNOWN_*_KINDS"
            );
        }
    }
}

fn sdk_protocol_source() -> Option<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/sdk/typescript/src/protocol.ts");
    std::fs::read_to_string(path).ok()
}

/// Tag parity is not enough: a variant can keep its name and gain a field,
/// and every JS client would then be unable to read the new data while all
/// existing tests stay green. Renaming a field is worse, because the SDK
/// keeps compiling against a name the wire no longer carries. Check the
/// payload shape too, from the same side the change is made on.
#[test]
fn typescript_sdk_lists_every_field() {
    let Some(sdk) = sdk_protocol_source() else {
        return;
    };
    for (file, enum_name, tag) in [("requests.rs", "ApiRequest", "req"), ("events.rs", "ApiEvent", "ev")] {
        for (variant, fields) in enum_variant_fields(file, enum_name) {
            let Some(block) = sdk_variant_block(&sdk, tag, &variant) else {
                panic!(
                    "{enum_name}::{variant} has no `{tag}: \"{variant}\"` member in \
                     packages/sdk/typescript/src/protocol.ts"
                );
            };
            for field in fields {
                assert!(
                    block.contains(&format!("{field}:")) || block.contains(&format!("{field}?:")),
                    "{enum_name}::{variant}.{field} is missing from its TypeScript member \
                     in packages/sdk/typescript/src/protocol.ts:\n{block}"
                );
            }
        }
    }
}

/// Snake-cased variant names paired with their serialized field names.
fn enum_variant_fields(file: &str, enum_name: &str) -> Vec<(String, Vec<String>)> {
    let body = enum_body(file, enum_name);
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in body.lines() {
        let Some(rest) = line.strip_prefix("    ") else {
            continue;
        };
        if rest.starts_with(' ') {
            // A field line inside the variant currently being collected.
            if let Some((_, fields)) = out.last_mut()
                && let Some(name) = field_name(rest)
            {
                fields.push(name);
            }
            continue;
        }
        let name: String = rest.chars().take_while(|ch| ch.is_ascii_alphanumeric()).collect();
        let Some(first) = name.chars().next() else {
            continue;
        };
        if !first.is_ascii_uppercase() || name == "Unknown" {
            continue;
        }
        // Single-line variants carry their fields inline: `Foo { a: T, b: U },`.
        let inline = rest
            .split_once('{')
            .and_then(|(_, tail)| tail.rsplit_once('}'))
            .map(|(inner, _)| {
                inner
                    .split(',')
                    .filter_map(|part| field_name(part.trim()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.push((snake_case(&name), inline));
    }
    out
}

/// `name` from a `name: Type` field line, skipping attributes and comments.
fn field_name(line: &str) -> Option<String> {
    let line = line.trim();
    if line.starts_with('#') || line.starts_with("//") || line.is_empty() {
        return None;
    }
    let (name, _) = line.split_once(':')?;
    let name = name.trim();
    if name.is_empty() || !name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        return None;
    }
    Some(name.to_string())
}

fn enum_body(file: &str, enum_name: &str) -> String {
    let source = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file))
        .expect("read API source");
    let start = source.find(&format!("pub enum {enum_name} {{")).expect("enum present");
    let body = &source[start..];
    let end = body.find("\n}").unwrap_or(body.len());
    body[..end].to_string()
}

/// Snake-cased variant names of `enum_name`, excluding the `Unknown` catch-all.
fn enum_variants(file: &str, enum_name: &str) -> Vec<String> {
    let source = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file))
        .expect("read API source");
    let start = source.find(&format!("pub enum {enum_name} {{")).expect("enum present");
    let body = &source[start..];
    let end = body.find("\n}").unwrap_or(body.len());
    body[..end]
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("    ")?;
            if rest.starts_with(' ') {
                return None;
            }
            let name: String = rest.chars().take_while(|ch| ch.is_ascii_alphanumeric()).collect();
            let mut chars = name.chars();
            let first = chars.next()?;
            if !first.is_ascii_uppercase() || name == "Unknown" {
                return None;
            }
            Some(snake_case(&name))
        })
        .collect()
}

fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for (index, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

#[test]
fn text_framing_is_additive_and_accepts_unframed_legacy_deltas() {
    let old = r#"{"v":1,"ev":"text_delta","session_id":"s1","text":"hello"}"#;
    let frame: ServerFrame = serde_json::from_str(old).unwrap();
    assert!(matches!(frame.event, ApiEvent::TextDelta { message_id: None, .. }));
    assert_eq!(serde_json::to_string(&frame).unwrap(), old);
    for event in [
        ApiEvent::TextDelta {
            session_id: "s1".into(),
            text: "hi".into(),
            message_id: Some("m1".into()),
        },
        ApiEvent::TextDone {
            session_id: "s1".into(),
            message_id: Some("m1".into()),
        },
        ApiEvent::TextReplace {
            session_id: "s1".into(),
            text: "".into(),
            message_id: Some("m1".into()),
        },
    ] {
        let frame = ServerFrame::event(event);
        let wire = serde_json::to_value(&frame).unwrap();
        assert_eq!(wire["message_id"], "m1");
        assert_eq!(serde_json::from_value::<ServerFrame>(wire).unwrap().event, frame.event);
    }
}

#[test]
fn a_client_skips_an_event_kind_it_does_not_know() {
    // The real client parser, fed a frame from a future daemon: it must skip the
    // frame and keep going rather than fail the connection.
    let stream = concat!(
        "{\"v\":1,\"ev\":\"some_future_event\",\"payload\":123}\n",
        "{\"v\":1,\"ev\":\"turn_done\",\"session_id\":\"s1\"}\n"
    );
    let mut out: Vec<u8> = Vec::new();
    let mut client = HarnessClient::new(std::io::BufReader::new(stream.as_bytes()), &mut out);
    let frame = client.recv().unwrap();
    assert!(
        matches!(frame.event, ApiEvent::TurnDone { .. }),
        "the unknown kind must be skipped, not returned or fatal"
    );
}

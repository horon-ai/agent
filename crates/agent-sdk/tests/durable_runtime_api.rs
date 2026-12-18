//! Durable-runtime surface of the Rust SDK (protocol minor 14).
//!
//! The invariant worth stating: a gated call against a server that did not
//! advertise the capability must fail before anything reaches the wire. A
//! legacy server would otherwise answer `unknown_request`, or act on a request
//! whose reply shape it cannot produce.

#![cfg(unix)]

use horon_agent_harness_api::{
    API_VERSION_MAJOR, ApiEvent, ApiRequest, ClientFrame, ServerFrame, SnapshotMarkerInfo, read_frame, write_frame,
};
use horon_agent_sdk::{ConnectOptions, HoronAgentClient};
use std::io::{BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LEGACY: &[&str] = &["sessions", "streaming"];

fn reply(frame: &ClientFrame, event: ApiEvent, writer: &mut dyn Write) {
    write_frame(
        &mut { writer },
        &ServerFrame {
            v: API_VERSION_MAJOR,
            reply_to: Some(frame.id),
            event,
        },
    )
    .expect("reply");
}

fn push(event: ApiEvent, writer: &mut dyn Write) {
    write_frame(
        &mut { writer },
        &ServerFrame {
            v: API_VERSION_MAJOR,
            reply_to: None,
            event,
        },
    )
    .expect("push");
}

/// The closest harness to the production path: a path-bound listener, dialed by
/// the real client, with the same handshake and framing a bridge uses.
fn listen(
    capabilities: &'static [&'static str],
    handle: impl Fn(&ClientFrame, &mut dyn Write) + Send + Sync + 'static,
) -> (std::path::PathBuf, Arc<Mutex<Vec<ApiRequest>>>) {
    let dir = std::path::PathBuf::from("/tmp").join(format!(
        "horon-qa-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let socket = dir.join("api.sock");
    let listener = UnixListener::bind(&socket).expect("bind");
    let log: Arc<Mutex<Vec<ApiRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&log);
    let handle = Arc::new(handle);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let recorded = Arc::clone(&recorded);
            let handle = Arc::clone(&handle);
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut writer = stream;
                while let Ok(frame) = read_frame::<_, ClientFrame>(&mut reader) {
                    if let ApiRequest::Hello { .. } = frame.request {
                        let reply = ServerFrame {
                            v: API_VERSION_MAJOR,
                            reply_to: Some(frame.id),
                            event: ApiEvent::HelloOk {
                                version: API_VERSION_MAJOR,
                                server: "durable-qa/1.0".to_string(),
                                capabilities: capabilities.iter().map(|cap| (*cap).to_string()).collect(),
                            },
                        };
                        write_frame(&mut &writer, &reply).expect("hello reply");
                        continue;
                    }
                    recorded.lock().expect("request log").push(frame.request.clone());
                    handle(&frame, &mut writer);
                }
            });
        }
    });
    (socket, log)
}

#[test]
fn a_legacy_client_on_a_real_socket_gets_no_new_event_and_an_unsupported_error() {
    let (socket, log) = listen(LEGACY, |frame, writer| match &frame.request {
        ApiRequest::Ping => {
            push(
                ApiEvent::SnapshotMarker {
                    session_id: "s1".into(),
                    marker: SnapshotMarkerInfo {
                        generation: "gen-1".into(),
                        seq: 1,
                        marker_id: "marker-1".into(),
                    },
                },
                writer,
            );
            push(
                ApiEvent::SessionStatus {
                    session_id: "s1".into(),
                    status: "idle".into(),
                    pending_soft_interrupts: None,
                },
                writer,
            );
            reply(frame, ApiEvent::Pong, writer);
        }
        ApiRequest::GetRuntimeState { .. } => reply(
            frame,
            ApiEvent::Error {
                code: horon_agent_harness_api::ErrorCode::Unsupported,
                message: "get_runtime_state requires the `durable_runtime_v1` capability".into(),
                details: None,
            },
            writer,
        ),
        other => panic!("unexpected request: {other:?}"),
    });

    let client = HoronAgentClient::connect(ConnectOptions {
        socket_path: Some(socket.clone()),
        request_timeout: Some(Duration::from_secs(10)),
        ensure_runtime: false,
        ..Default::default()
    })
    .expect("dial the listener");

    for capability in ["durable_runtime_v1", "snapshot_marker_v1", "ask_receipts_v1"] {
        assert!(!client.supports(capability), "{capability} must not be claimed");
    }

    let stream = client.events(Some("s1"));
    client.ping().expect("ping");
    let event = stream
        .next_timeout(Duration::from_secs(5))
        .expect("the ungated event must arrive");
    assert!(
        matches!(event, ApiEvent::SessionStatus { .. }),
        "no new event may reach a connection that did not negotiate it: {event:?}"
    );

    let error = client.get_runtime_state("s1").expect_err("a legacy server must refuse");
    assert_eq!(error.code(), "unsupported");
    let sent = log.lock().expect("request log").clone();
    assert!(
        !sent
            .iter()
            .any(|request| matches!(request, ApiRequest::GetRuntimeState { .. })),
        "the SDK must refuse before writing the request: {sent:?}"
    );

    let raw = HoronAgentClient::connect(ConnectOptions {
        socket_path: Some(socket.clone()),
        request_timeout: Some(Duration::from_secs(10)),
        ensure_runtime: false,
        ..Default::default()
    })
    .expect("dial the listener");
    let error = raw
        .request(ApiRequest::GetRuntimeState {
            session_id: "s1".into(),
        })
        .expect("a raw request is written");
    match error.event {
        ApiEvent::Error { code, message, .. } => {
            assert_eq!(code, horon_agent_harness_api::ErrorCode::Unsupported);
            assert!(message.contains("durable_runtime_v1"), "{message}");
        }
        other => panic!("a legacy server must answer unsupported, got {other:?}"),
    }

    drop(client);
    drop(raw);
    let _ = std::fs::remove_dir_all(socket.parent().expect("parent"));
}

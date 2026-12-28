//! Client behavior against a fake harness.
//!
//! The correlation logic is the part of an SDK that fails silently: a reply
//! delivered to the wrong waiter, or a stream event swallowed by a request
//! that happened to be in flight, produces a hang rather than an error. None
//! of that is visible from a passing `cargo build`, so it is driven here
//! against a scripted server on a real socket pair.

#![cfg(unix)]

use horon_agent_harness_api::{
    API_VERSION_MAJOR, ApiEvent, ApiRequest, ClientFrame, ServerFrame, SessionInfo, read_frame, write_frame,
};
use horon_agent_sdk::{ConnectOptions, HoronAgentClient, PermissionDecision, RunOptions, Transport};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// Exercise the real client transport over a socket pair.
struct PairTransport(UnixStream);

impl Transport for PairTransport {
    fn split(self: Box<Self>) -> horon_agent_sdk::Result<(Box<dyn BufRead + Send>, Box<dyn Write + Send>)> {
        let writer = self.0.try_clone().expect("socket pair must clone");
        Ok((Box::new(BufReader::new(self.0)), Box::new(writer)))
    }
}

fn session(id: &str) -> SessionInfo {
    SessionInfo {
        edit_stats: None,
        user_connected: false,
        has_parent: false,
        parent_session_id: None,
        agent_label: None,
        swarm_status: None,
        session_id: id.to_string(),
        working_dir: None,
        title: None,
        status: "idle".to_string(),
        transcript_bytes: None,
        saved: false,
        updated_at_ms: None,
        last_active_at_ms: None,
        archived: false,
        archived_at_ms: None,
        save_label: None,
    }
}

/// Start a fake harness on one end of a socket pair. `handle` is called for
/// every client frame with a writer for replies.
fn fake_harness(handle: impl Fn(&ClientFrame, &mut dyn Write) + Send + 'static) -> HoronAgentClient {
    let (ours, theirs) = UnixStream::pair().expect("socket pair");
    std::thread::spawn(move || {
        let mut reader = BufReader::new(theirs.try_clone().expect("clone"));
        let mut writer = theirs;
        while let Ok(frame) = read_frame::<_, ClientFrame>(&mut reader) {
            // The handshake is boilerplate every test would repeat.
            if let ApiRequest::Hello { .. } = frame.request {
                let reply = ServerFrame {
                    v: API_VERSION_MAJOR,
                    reply_to: Some(frame.id),
                    event: ApiEvent::HelloOk {
                        version: API_VERSION_MAJOR,
                        server: "fake-harness/1.0".to_string(),
                        capabilities: vec!["sessions".to_string()],
                    },
                };
                write_frame(&mut writer, &reply).expect("hello reply");
                continue;
            }
            handle(&frame, &mut writer);
        }
    });
    HoronAgentClient::connect_with(
        Box::new(PairTransport(ours)),
        ConnectOptions {
            request_timeout: Some(Duration::from_secs(5)),
            ensure_runtime: false,
            ..Default::default()
        },
    )
    .expect("handshake must succeed")
}

fn reply(frame: &ClientFrame, event: ApiEvent, writer: &mut dyn Write) {
    let out = ServerFrame {
        v: API_VERSION_MAJOR,
        reply_to: Some(frame.id),
        event,
    };
    write_frame(&mut { writer }, &out).expect("reply");
}

fn push(event: ApiEvent, writer: &mut dyn Write) {
    let out = ServerFrame {
        v: API_VERSION_MAJOR,
        reply_to: None,
        event,
    };
    write_frame(&mut { writer }, &out).expect("push");
}

/// A bridge that is on its way out takes the connection and drops it unread.
/// The client that may start the runtime reaches the next bridge instead.
#[test]
fn a_connection_to_a_leaving_bridge_is_made_again() {
    let dir = tempfile::tempdir().expect("temp dir");
    let socket = dir.path().join("api.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
    std::thread::spawn(move || {
        let mut hellos = 0;
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            // A probe connects and leaves without a frame.
            let Ok(frame) = read_frame::<_, ClientFrame>(&mut reader) else {
                continue;
            };
            hellos += 1;
            if hellos > 1 {
                let event = ApiEvent::HelloOk {
                    version: API_VERSION_MAJOR,
                    server: "next-bridge".to_string(),
                    capabilities: vec![],
                };
                reply(&frame, event, &mut stream);
            }
        }
    });
    let client = HoronAgentClient::connect(ConnectOptions {
        socket_path: Some(socket),
        ensure_runtime: true,
        ..Default::default()
    });
    assert_eq!(client.expect("the next bridge").server, "next-bridge");
}

/// A thread that waits for more than the stream parks instead of blocking on it,
/// so an event and the end of the connection both have to end that rest.
#[test]
fn an_event_and_the_end_of_the_stream_unpark_the_named_thread() {
    let client = fake_harness(|frame, writer| {
        if let ApiRequest::ListSessions { .. } = &frame.request {
            // After the caller has read the empty stream and parked.
            std::thread::sleep(Duration::from_millis(50));
            push(
                ApiEvent::TextDelta {
                    session_id: "s".to_string(),
                    text: "hello".to_string(),
                    message_id: None,
                },
                writer,
            );
            // Ends the harness thread, and with it the connection.
            std::panic::resume_unwind(Box::new(()));
        }
    });
    let stream = client.events(None);
    stream.unpark_on_event(std::thread::current());
    client
        .notify(ApiRequest::ListSessions {
            include_archived: false,
            limit: None,
        })
        .expect("the request leaves");

    let started = std::time::Instant::now();
    let mut heard = None;
    loop {
        let ended = client.is_closed();
        match stream.next_result_timeout(Duration::ZERO).expect("no overflow") {
            Some(event) => heard = Some(event),
            None if ended => break,
            None => std::thread::park_timeout(Duration::from_secs(20)),
        }
    }
    assert!(matches!(heard, Some(ApiEvent::TextDelta { text, .. }) if text == "hello"));
    assert!(started.elapsed() < Duration::from_secs(10), "a rest ran to its limit");
}

/// Replies must go to the request that asked for them, not to whichever one
/// happens to be waiting. Answered out of order on purpose: in-order delivery
/// would pass even with the correlation removed entirely.
#[test]
fn out_of_order_replies_reach_the_right_waiter() {
    let client = fake_harness(|frame, writer| match &frame.request {
        // Delay the first request's reply so the second overtakes it.
        ApiRequest::AttachSession { session_id, .. } => {
            let id = session_id.clone();
            std::thread::sleep(Duration::from_millis(120));
            reply(frame, ApiEvent::Attached { session: session(&id) }, writer);
        }
        ApiRequest::Ping => reply(frame, ApiEvent::Pong, writer),
        _ => {}
    });

    let slow = {
        let client = client.clone();
        std::thread::spawn(move || client.attach_session("slow-session"))
    };
    std::thread::sleep(Duration::from_millis(20));
    client.ping().expect("the fast request must not wait on the slow one");
    let attached = slow.join().expect("thread").expect("attach must succeed");
    assert_eq!(attached.session_id, "slow-session");
}

/// An approval that arrives during an ordinary flood is still delivered: the
/// reserve exists so the frame a caller acts on is never the one dropped.
#[test]
fn a_control_frame_survives_an_overflowing_ordinary_flood() {
    let client = fake_harness(|frame, writer| {
        if let ApiRequest::Ping = frame.request {
            for i in 0..64 {
                push(
                    ApiEvent::TextDelta {
                        message_id: None,
                        session_id: "s1".to_string(),
                        text: format!("chunk{i}"),
                    },
                    writer,
                );
            }
            push(
                ApiEvent::PermissionRequest {
                    session_id: "s1".to_string(),
                    request_id: "p1".to_string(),
                    tool_name: "bash".to_string(),
                    description: "rm -rf build".to_string(),
                },
                writer,
            );
            reply(frame, ApiEvent::Pong, writer);
        }
    });
    let stream = client.events_with_limits(Some("s1"), 4, 4096);
    client.ping().expect("ping");

    let mut delivered = 0;
    let mut approval = false;
    let error = loop {
        match stream.next_result() {
            Ok(Some(ApiEvent::PermissionRequest { request_id, .. })) => {
                assert_eq!(request_id, "p1");
                approval = true;
                delivered += 1;
            }
            Ok(Some(_)) => delivered += 1,
            Ok(None) => panic!("the stream closed without reporting the overflow"),
            Err(error) => break error,
        }
    };
    assert!(approval, "a permission request must never be lost in an ordinary flood");
    assert_eq!(delivered, 5, "four ordinary frames plus the approval");
    assert_eq!(error.kind, horon_agent_sdk::ErrorKind::EventBufferOverflow);
}

/// A message sent during another client's turn is answered by the turn after it.
#[test]
fn run_skips_the_turn_of_another_client_that_ran_first() {
    let client = fake_harness(|frame, writer| {
        let ApiRequest::SendMessage { session_id, .. } = &frame.request else {
            return;
        };
        let session_id = || session_id.clone();
        for (text, message_pending) in [("earlier", false), ("theirs", true), ("ours", false)] {
            if text == "theirs" {
                push(
                    ApiEvent::MessageAccepted {
                        session_id: session_id(),
                    },
                    writer,
                );
            }
            push(
                ApiEvent::TextDelta {
                    session_id: session_id(),
                    text: text.to_string(),
                    message_id: None,
                },
                writer,
            );
            push(
                ApiEvent::TurnDone {
                    session_id: session_id(),
                    pending_soft_interrupts: None,
                    message_pending,
                },
                writer,
            );
        }
    });
    let turn = client.run("s1", "hi", Default::default()).expect("the last turn");
    assert_eq!(turn.text, "ours");
}

/// A refusal answers the message it names, so the turn that is already running
/// neither fails nor loses its end.
#[test]
fn a_refused_message_fails_its_own_run_only() {
    let client = fake_harness(|frame, writer| match &frame.request {
        ApiRequest::SendMessage {
            session_id, content, ..
        } if content == "first" => push(
            ApiEvent::MessageAccepted {
                session_id: session_id.clone(),
            },
            writer,
        ),
        ApiRequest::SendMessage { .. } => reply(
            frame,
            ApiEvent::Error {
                code: horon_agent_harness_api::ErrorCode::Internal,
                message: "busy".to_string(),
                details: None,
            },
            writer,
        ),
        ApiRequest::Ping => {
            push(
                ApiEvent::TurnDone {
                    session_id: "s1".to_string(),
                    pending_soft_interrupts: None,
                    message_pending: false,
                },
                writer,
            );
            reply(frame, ApiEvent::Pong, writer);
        }
        _ => {}
    });
    let first = {
        let client = client.clone();
        std::thread::spawn(move || client.run("s1", "first", Default::default()))
    };
    std::thread::sleep(Duration::from_millis(50));
    let refused = client.run("s1", "second", Default::default()).unwrap_err();
    assert!(refused.to_string().contains("busy"), "{refused}");
    client.ping().expect("ping");
    first.join().unwrap().expect("the first turn still ends");
}

/// `run` collects one turn: text, reasoning, tool calls, usage. The turn ends
/// on `turn_done` rather than on the stream closing.
#[test]
fn run_collects_one_turn() {
    let client = fake_harness(|frame, writer| {
        if let ApiRequest::SendMessage { session_id, .. } = &frame.request {
            let s = session_id.clone();
            push(ApiEvent::MessageAccepted { session_id: s.clone() }, writer);
            push(
                ApiEvent::ReasoningDelta {
                    session_id: s.clone(),
                    text: "thinking".to_string(),
                },
                writer,
            );
            push(
                ApiEvent::TextDelta {
                    message_id: None,
                    session_id: s.clone(),
                    text: "hello ".to_string(),
                },
                writer,
            );
            push(
                ApiEvent::ToolDone {
                    session_id: s.clone(),
                    call_id: "c1".to_string(),
                    name: "bash".to_string(),
                    output: "ok".to_string(),
                    error: None,
                    verdict: None,
                },
                writer,
            );
            push(
                ApiEvent::TextDelta {
                    message_id: None,
                    session_id: s.clone(),
                    text: "world".to_string(),
                },
                writer,
            );
            push(
                ApiEvent::TokenUsage {
                    session_id: s.clone(),
                    input: 10,
                    output: 5,
                    cache_read_input: Some(2),
                    cache_creation_input: Some(3),
                },
                writer,
            );
            push(
                ApiEvent::TurnDone {
                    session_id: s,
                    pending_soft_interrupts: None,
                    message_pending: false,
                },
                writer,
            );
        }
    });

    let turn = client
        .run("s1", "hi", Default::default())
        .expect("the turn must complete");
    assert_eq!(turn.text, "hello world");
    assert_eq!(turn.final_text, "hello world");
    assert!(turn.messages.is_empty());
    assert_eq!(turn.reasoning, "thinking");
    assert_eq!(turn.tool_calls.len(), 1);
    assert_eq!(turn.tool_calls[0].name, "bash");
    let usage = turn.usage.expect("usage");
    assert_eq!(usage.input, 10);
    assert_eq!(usage.output, 5);
    assert_eq!(usage.cache_read_input, Some(2));
    assert_eq!(usage.cache_creation_input, Some(3));
}

/// The daemon asks with `approval_pending`, so that is what `auto_approve` has
/// to answer. The turn ends only once the answer arrived.
#[test]
fn auto_approve_answers_a_parked_approval() {
    let client = fake_harness(|frame, writer| match &frame.request {
        ApiRequest::SendMessage { session_id, .. } => {
            let session_id = session_id.clone();
            push(
                ApiEvent::MessageAccepted {
                    session_id: session_id.clone(),
                },
                writer,
            );
            let ask = |request_id: &str, message_pending: bool| ApiEvent::ApprovalPending {
                session_id: session_id.clone(),
                request_id: request_id.to_string(),
                action: "bash".to_string(),
                expires_at: None,
                tool_call_id: None,
                summary: None,
                message_pending,
            };
            // Another client's turn runs first, and its question is not ours.
            push(ask("theirs", true), writer);
            push(ask("req_1", false), writer);
        }
        ApiRequest::PermissionResponse {
            session_id,
            request_id,
            decision,
        } => {
            assert_eq!((request_id.as_str(), *decision), ("req_1", PermissionDecision::Allow));
            reply(frame, ApiEvent::Ok, writer);
            push(
                ApiEvent::TurnDone {
                    session_id: session_id.clone(),
                    pending_soft_interrupts: None,
                    message_pending: false,
                },
                writer,
            );
        }
        _ => {}
    });
    let options = RunOptions {
        auto_approve: true,
        ..Default::default()
    };
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let turn = client.run("s1", "hi", options);
        assert!(done.send(turn).is_ok(), "the test waits for the turn");
    });
    finished
        .recv_timeout(Duration::from_secs(5))
        .expect("the parked approval must be answered")
        .expect("the turn must complete");
}

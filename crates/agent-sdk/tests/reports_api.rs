//! The report and acknowledgement surface over the Rust SDK: `search_sessions`,
//! `list_artifacts`, `usage_report`, `ack_approval` and `ack_failover`.
//!
//! Each call is checked twice: the request the client wrote must be exactly the
//! one the wire contract names, including an absent `limit` and an absent
//! `session_id` staying absent rather than becoming a default, and the reply
//! must reach the caller as the typed payload. The two acks answer with a bare
//! `ok`, so a server that answers with the ack event instead is an error rather
//! than a success the caller cannot distinguish from a real acknowledgement.

#![cfg(unix)]

use horon_agent_harness_api::{
    API_VERSION_MAJOR, ApiEvent, ApiRequest, ClientFrame, ServerFrame, SessionSearchHit, read_frame, write_frame,
};
use horon_agent_sdk::{ConnectOptions, HoronAgentClient, Transport};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct PairTransport(UnixStream);

impl Transport for PairTransport {
    fn split(self: Box<Self>) -> horon_agent_sdk::Result<(Box<dyn BufRead + Send>, Box<dyn Write + Send>)> {
        let writer = self.0.try_clone().expect("socket pair must clone");
        Ok((Box::new(BufReader::new(self.0)), Box::new(writer)))
    }
}

fn harness(
    handle: impl Fn(&ClientFrame, &mut dyn Write) + Send + 'static,
) -> (HoronAgentClient, Arc<Mutex<Vec<ApiRequest>>>) {
    let log: Arc<Mutex<Vec<ApiRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&log);
    let (ours, theirs) = UnixStream::pair().expect("socket pair");
    std::thread::spawn(move || {
        let mut reader = BufReader::new(theirs.try_clone().expect("clone"));
        let mut writer = theirs;
        while let Ok(frame) = read_frame::<_, ClientFrame>(&mut reader) {
            if let ApiRequest::Hello { .. } = frame.request {
                let reply = ServerFrame {
                    v: API_VERSION_MAJOR,
                    reply_to: Some(frame.id),
                    event: ApiEvent::HelloOk {
                        version: API_VERSION_MAJOR,
                        server: "fake-harness/1.0".into(),
                        capabilities: Vec::new(),
                    },
                };
                write_frame(&mut writer, &reply).expect("hello reply");
                continue;
            }
            recorded.lock().expect("request log").push(frame.request.clone());
            handle(&frame, &mut writer);
        }
    });
    let client = HoronAgentClient::connect_with(
        Box::new(PairTransport(ours)),
        ConnectOptions {
            request_timeout: Some(Duration::from_secs(5)),
            ensure_runtime: false,
            ..Default::default()
        },
    )
    .expect("handshake must succeed");
    (client, log)
}

fn reply(frame: &ClientFrame, event: ApiEvent, mut writer: &mut dyn Write) {
    write_frame(
        &mut writer,
        &ServerFrame {
            v: API_VERSION_MAJOR,
            reply_to: Some(frame.id),
            event,
        },
    )
    .expect("reply");
}

fn sent(log: &Arc<Mutex<Vec<ApiRequest>>>) -> Vec<ApiRequest> {
    log.lock().expect("request log").clone()
}

fn hit(session_id: &str, preview: &str) -> SessionSearchHit {
    SessionSearchHit {
        session_id: session_id.to_string(),
        title: None,
        role: "user".into(),
        preview: preview.to_string(),
        at: "2026-01-01T00:00:00Z".into(),
    }
}

#[test]
fn search_sessions_sends_the_query_and_no_limit_by_default() {
    let (client, log) = harness(|frame, writer| match &frame.request {
        ApiRequest::SearchSessions { query, limit } => {
            assert_eq!(query, "fixture", "the query travels unchanged");
            assert_eq!(*limit, None, "an omitted limit must stay omitted");
            reply(
                frame,
                ApiEvent::SessionSearchResults {
                    query: query.clone(),
                    results: vec![hit("s1", "...fixture..."), hit("s2", "fixture again")],
                },
                writer,
            )
        }
        other => panic!("unexpected request: {other:?}"),
    });

    let hits = client.search_sessions("fixture", None).expect("the reply decodes");

    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].session_id, "s1");
    assert_eq!(hits[0].preview, "...fixture...");
    assert_eq!(hits[1].role, "user");
    assert_eq!(
        sent(&log),
        vec![ApiRequest::SearchSessions {
            query: "fixture".into(),
            limit: None,
        }]
    );
}

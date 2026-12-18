//! Replication and cursor-history client behavior on a real socket pair.
//!
//! The canonical-bytes case is the point of this file: a client that parses
//! `canonical_json` into a number model and re-serializes it changes the
//! event's identity, and nothing else in the suite would notice.

#![cfg(unix)]

use horon_agent_harness_api::{
    API_VERSION_MAJOR, ApiEvent, ApiRequest, CanonicalEventRecord, CanonicalRecordRef, ClientFrame, ErrorCode,
    ServerFrame, read_frame, write_frame,
};
use horon_agent_sdk::{ConnectOptions, HoronAgentClient, Transport};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

const CANONICAL: &str = r#"{"schema_version":1,"payload":{"big":18446744073709551615,"one":1.0,"negative_zero":-0.0}}"#;

struct PairTransport(UnixStream);

impl Transport for PairTransport {
    fn split(self: Box<Self>) -> horon_agent_sdk::Result<(Box<dyn BufRead + Send>, Box<dyn Write + Send>)> {
        let writer = self.0.try_clone().expect("socket pair must clone");
        Ok((Box::new(BufReader::new(self.0)), Box::new(writer)))
    }
}

fn fake_harness(
    capabilities: Vec<&'static str>,
    handle: impl Fn(&ClientFrame, &mut dyn Write) + Send + 'static,
) -> HoronAgentClient {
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
                        server: "fake-harness/1.0".to_string(),
                        capabilities: capabilities.iter().map(|cap| (*cap).to_string()).collect(),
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

const CAPABILITIES: [&str; 4] = [
    "sessions",
    "session_event_store_v1",
    "session_replication_v1",
    "session_history_cursor_v1",
];

#[test]
fn export_preserves_canonical_bytes_and_import_is_idempotent() {
    let client = fake_harness(CAPABILITIES.to_vec(), |frame, writer| match frame.request {
        ApiRequest::ExportSessionEvents { .. } => reply(
            frame,
            ApiEvent::SessionEventPage {
                session_id: "s1".into(),
                heads: vec!["h1".into()],
                events: vec![CanonicalEventRecord {
                    event_id: "11111111-1111-4111-8111-111111111111".into(),
                    content_hash: "c".repeat(64),
                    canonical_json: CANONICAL.into(),
                }],
                next_cursor: Some("cursor".into()),
                blob_refs: Vec::new(),
                record_refs: vec![CanonicalRecordRef {
                    position: 0,
                    event_id: "22222222-2222-4222-8222-222222222222".into(),
                    content_hash: "d".repeat(64),
                    sha256: "e".repeat(64),
                    size: 4096,
                }],
            },
            writer,
        ),
        ApiRequest::ImportSessionEvents { ref events, .. } => {
            assert_eq!(events[0].canonical_json, CANONICAL);
            reply(
                frame,
                ApiEvent::SessionImportResult {
                    session_id: "s1".into(),
                    accepted_ids: vec![events[0].event_id.clone()],
                    heads: vec!["h1".into()],
                    retry_cursor: None,
                    conflict_heads: Vec::new(),
                },
                writer,
            )
        }
        _ => reply(
            frame,
            ApiEvent::Error {
                code: ErrorCode::UnknownRequest,
                message: "unexpected request".into(),
                details: None,
            },
            writer,
        ),
    });

    let page = client
        .export_session_events("s1", Vec::new(), Vec::new(), None)
        .expect("export");
    assert_eq!(page.events[0].canonical_json, CANONICAL);
    assert!(page.events[0].canonical_json.contains("18446744073709551615"));
    assert!(page.events[0].canonical_json.contains("-0.0"));
    assert_eq!(page.record_refs[0].size, 4096);
    assert_eq!(page.next_cursor.as_deref(), Some("cursor"));

    let imported = client.import_session_events(&page, None).expect("import");
    assert_eq!(
        imported.accepted_ids,
        vec!["11111111-1111-4111-8111-111111111111".to_string()]
    );
    let again = client.import_session_events(&page, None).expect("retransmit");
    assert_eq!(again.accepted_ids, imported.accepted_ids);
}

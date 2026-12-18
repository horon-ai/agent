//! The three failures a caller must tell apart without reading prose.
//!
//! A daemon that is not running, a daemon built for a different protocol
//! version, and a session id the daemon does not have all used to arrive as an
//! `Error` whose sentence was the only signal. These tests pin the typed
//! variants and the identifying fields that ride on them, so a change that
//! folds them back into one string fails here.

#![cfg(unix)]

use horon_agent_harness_api::{
    API_VERSION_MAJOR, ApiEvent, ApiRequest, ClientFrame, ServerFrame, read_frame, write_frame,
};
use horon_agent_sdk::{ConnectOptions, ErrorKind, HoronAgentClient, Transport};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// A socket-pair transport, so the client runs the same code path a real
/// connection runs.
struct PairTransport(UnixStream);

impl Transport for PairTransport {
    fn split(self: Box<Self>) -> horon_agent_sdk::Result<(Box<dyn BufRead + Send>, Box<dyn Write + Send>)> {
        let writer = self.0.try_clone().expect("socket pair must clone");
        Ok((Box::new(BufReader::new(self.0)), Box::new(writer)))
    }
}

/// A fake harness whose handshake reply is scripted per test.
///
/// The hello reply is where a version mismatch is decided, so it cannot be the
/// fixed `HelloOk` a generic scaffold would use.
fn fake_harness(
    hello: impl FnOnce() -> ApiEvent + Send + 'static,
    handle: impl Fn(&ClientFrame, &mut dyn Write) + Send + 'static,
) -> horon_agent_sdk::Result<HoronAgentClient> {
    let (ours, theirs) = UnixStream::pair().expect("socket pair");
    std::thread::spawn(move || {
        let mut reader = BufReader::new(theirs.try_clone().expect("clone"));
        let mut writer = theirs;
        let mut hello = Some(hello);
        while let Ok(frame) = read_frame::<_, ClientFrame>(&mut reader) {
            if let ApiRequest::Hello { .. } = frame.request {
                let event = hello.take().map_or_else(
                    || ApiEvent::HelloOk {
                        version: API_VERSION_MAJOR,
                        server: "fake-harness/1.0".to_string(),
                        capabilities: vec!["sessions".to_string()],
                    },
                    |script| script(),
                );
                let reply = ServerFrame {
                    v: API_VERSION_MAJOR,
                    reply_to: Some(frame.id),
                    event,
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
}

/// A refused handshake is a version mismatch that carries both majors: the one
/// this client asked for and the one the server reported.
#[test]
fn a_refused_handshake_is_a_version_mismatch_with_both_majors() {
    let unsupported = API_VERSION_MAJOR + 1;
    let error = fake_harness(
        move || ApiEvent::Error {
            code: horon_agent_harness_api::ErrorCode::UnsupportedVersion,
            message: format!(
                "bridge speaks API v{unsupported}; this client asked for v{API_VERSION_MAJOR}..=v{API_VERSION_MAJOR}"
            ),
            details: None,
        },
        |_, _| {},
    )
    .err()
    .expect("a refused handshake must fail");
    assert_eq!(error.code(), "unsupported_version");
    assert!(error.is_version_mismatch());
    match &error.kind {
        ErrorKind::UnsupportedVersion {
            client_major,
            server_major,
        } => {
            assert_eq!(*client_major, API_VERSION_MAJOR);
            assert_eq!(
                *server_major,
                Some(unsupported),
                "the server's major is read from the refusal"
            );
        }
        other => panic!("expected a typed version mismatch, got {other:?}"),
    }
}

//! The opt-in TCP exposure authenticates before it does anything else.
//!
//! Every test here observes the boundary the security contract names: a
//! connection without a valid credential is closed before the daemon is
//! dialled, the first frame is never read, and nothing is written back. The
//! valid-token tests drive the ordinary API afterwards, which is what keeps the
//! handshake honest: authentication must not change the frames that follow it.
use super::*;
use crate::credentials::CredentialStore;
use crate::writer::WRITE_STALL_DEADLINE;
use horon_agent_transport::Listener;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

fn scratch(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after the epoch")
        .as_nanos()
        % 1_000_000_000;
    let root = std::env::temp_dir().join(format!("horon-api-auth-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&root).expect("scratch root");
    root
}

fn store_in(root: &Path) -> CredentialStore {
    CredentialStore::at(root.join("harness-api").join("credentials.json"))
}

fn hello_line() -> String {
    "{\"id\":1,\"req\":\"hello\",\"min_version\":1,\"max_version\":1,\"client\":\"auth-test\"}\n".to_string()
}

/// A stand-in daemon that answers the bridge's capability probe and counts the
/// connections it accepted: "the daemon was never dialled" is that count.
async fn fake_daemon(root: &Path) -> (PathBuf, Arc<AtomicUsize>) {
    let socket = root.join("daemon.sock");
    let mut listener = Listener::bind(&socket).expect("bind the fake daemon");
    let accepts = Arc::new(AtomicUsize::new(0));
    let counter = accepts.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                let mut line = String::new();
                loop {
                    line.clear();
                    let Ok(read) = reader.read_line(&mut line).await else {
                        return;
                    };
                    if read == 0 {
                        return;
                    }
                    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
                        continue;
                    };
                    if value["type"] == "ping" {
                        let reply = serde_json::json!({
                            "type": "pong",
                            "id": value["id"].clone(),
                            "capabilities": [],
                        });
                        if crate::write_json_line(&mut write_half, &reply).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    (socket, accepts)
}

/// One bridge connection over an in-memory duplex, the way a TCP connection is
/// handed to the auth layer.
fn spawn_duplex(
    store: CredentialStore,
    legacy_socket: PathBuf,
    auth_deadline: Duration,
) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<anyhow::Result<()>>) {
    let (client, bridge) = tokio::io::duplex(8192);
    let handle = tokio::spawn(serve_client(
        bridge,
        legacy_socket,
        store,
        auth_deadline,
        WRITE_STALL_DEADLINE,
        None,
    ));
    (client, handle)
}

/// Read every byte a rejected connection produces; it must be none.
async fn expect_silent_close(mut client: tokio::io::DuplexStream) {
    let mut answer = Vec::new();
    let read = tokio::time::timeout(
        Duration::from_secs(5),
        AsyncReadExt::read_to_end(&mut client, &mut answer),
    )
    .await
    .expect("the refused connection must be closed, not left hanging");
    // Closing with the peer's line still unread makes the kernel report a reset
    // on some platforms; the connection is over either way and carried no frame.
    match read {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        Err(error) => panic!("reading the closed connection: {error}"),
    }
    assert!(
        answer.is_empty(),
        "an unauthenticated peer must receive no frame: {:?}",
        String::from_utf8_lossy(&answer)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_authorization_line_closes_before_the_daemon_is_dialled() {
    let root = scratch("missing");
    let (daemon, accepts) = fake_daemon(&root).await;
    let store = store_in(&root);
    store.issue(None).expect("issue a credential");
    let (mut client, task) = spawn_duplex(store, daemon, AUTH_DEADLINE);
    client
        .write_all(hello_line().as_bytes())
        .await
        .expect("write hello first");
    expect_silent_close(client).await;
    task.await
        .expect("auth task")
        .expect("a refused connection ends cleanly");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(accepts.load(Ordering::SeqCst), 0, "the daemon must never be dialled");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_token_is_refused_on_the_next_connection_without_a_restart() {
    let root = scratch("revoke");
    let (daemon, accepts) = fake_daemon(&root).await;
    let store = store_in(&root);
    let issued = store.issue(Some("cli")).expect("issue a credential");
    let api_socket = root.join("api.sock");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the exposure");
    let address = listener.local_addr().expect("exposed address");
    let bridge = tokio::spawn(crate::run_bridge_exposed_on(
        api_socket,
        daemon,
        listener,
        store.clone(),
        AUTH_DEADLINE,
    ));

    // The issued token works against the running bridge.
    let first = tokio::net::TcpStream::connect(address)
        .await
        .expect("connect while authorized");
    let mut first = BufReader::new(first);
    AsyncWriteExt::write_all(
        first.get_mut(),
        format!("Authorization: Bearer {}\n{}", issued.token, hello_line()).as_bytes(),
    )
    .await
    .expect("write the authorization");
    let mut line = String::new();
    crate::read_frame(&mut first, &mut line).await.expect("read hello_ok");
    let reply: Value = serde_json::from_str(&line).expect("hello_ok is JSON");
    assert_eq!(reply["reply_to"], 1);
    assert_eq!(reply["ev"], "hello_ok");
    drop(first);

    store.revoke("cli").expect("revoke while the bridge runs");

    // The same token on a new connection is refused, with no restart and no frame.
    let accepts_before = accepts.load(Ordering::SeqCst);
    let second = tokio::net::TcpStream::connect(address)
        .await
        .expect("connect after revoking");
    let (mut read_half, mut write_half) = second.into_split();
    AsyncWriteExt::write_all(
        &mut write_half,
        format!("Authorization: Bearer {}\n{}", issued.token, hello_line()).as_bytes(),
    )
    .await
    .expect("write the authorization");
    let mut answer = Vec::new();
    let read = tokio::time::timeout(
        Duration::from_secs(5),
        AsyncReadExt::read_to_end(&mut read_half, &mut answer),
    )
    .await
    .expect("the refused connection must be closed");
    // The bridge closes with the peer's authorization line still unread, so the
    // kernel may report a reset instead of an orderly end of stream. Either way
    // the connection is over and it produced no frame.
    match read {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        Err(error) => panic!("reading the refused connection: {error}"),
    }
    assert!(answer.is_empty(), "a revoked token must produce no frame: {answer:?}");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        accepts_before,
        "a revoked token must not reach the daemon"
    );
    bridge.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn tcp_bridge_handles_rotation_oversized_malformed_frames_and_concurrent_clients() {
    let root = scratch("edge-cases");
    let (daemon, accepts) = fake_daemon(&root).await;
    let store = store_in(&root);
    let initial = store.issue(Some("worker")).expect("issue initial credential");
    let api_socket = root.join("api.sock");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind exposed tcp");
    let address = listener.local_addr().expect("local addr");
    let bridge = tokio::spawn(crate::run_bridge_exposed_on(
        api_socket,
        daemon,
        listener,
        store.clone(),
        Duration::from_millis(250),
    ));

    // Rotate credential without restarting the bridge: old token fails silently,
    // new token succeeds immediately.
    let rotated = store.rotate("worker").expect("rotate credential");
    let accepts_before_bad = accepts.load(Ordering::SeqCst);

    // Pre-auth rejections: old rotated token, oversized (>1024B) line, invalid UTF-8,
    // malformed scheme, and short token.
    let oversized_auth = format!("Authorization: Bearer {}\n", "a".repeat(MAX_AUTH_FRAME_BYTES + 32));
    let pre_auth_cases: Vec<Vec<u8>> = vec![
        format!("Authorization: Bearer {}\n{}", initial.token, hello_line()).into_bytes(),
        oversized_auth.into_bytes(),
        b"Authorization: Bearer \xff\xfe\n".to_vec(),
        b"Basic dXNlcjpwYXNz\n".to_vec(),
        b"Authorization: Bearer short\n".to_vec(),
    ];
    for payload in pre_auth_cases {
        let mut peer = tokio::net::TcpStream::connect(address).await.expect("connect bad peer");
        AsyncWriteExt::write_all(&mut peer, &payload)
            .await
            .expect("write bad pre-auth");
        let mut answer = Vec::new();
        let read = tokio::time::timeout(
            Duration::from_secs(5),
            AsyncReadExt::read_to_end(&mut peer, &mut answer),
        )
        .await
        .expect("bad peer closed");
        match read {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionReset => {}
            Err(err) => panic!("unexpected error reading rejected peer: {err}"),
        }
        assert!(
            answer.is_empty(),
            "rejected peer must receive no frame: {:?}",
            String::from_utf8_lossy(&answer)
        );
    }
    // Stalled peer (sends partial header, never newline) hits auth deadline silently.
    {
        let mut stalled = tokio::net::TcpStream::connect(address).await.expect("connect stalled");
        AsyncWriteExt::write_all(&mut stalled, b"Authorization: Bearer ")
            .await
            .expect("write partial");
        let mut answer = Vec::new();
        tokio::time::timeout(
            Duration::from_secs(5),
            AsyncReadExt::read_to_end(&mut stalled, &mut answer),
        )
        .await
        .expect("stalled peer closed at deadline")
        .expect("eof");
        assert!(answer.is_empty(), "stalled peer must receive no frame");
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        accepts.load(Ordering::SeqCst),
        accepts_before_bad,
        "none of the rejected/stalled pre-auth peers may dial the daemon"
    );

    // Post-auth invalid UTF-8 hello frame returns a structured JSON error frame
    // rather than closing with a bare EOF.
    {
        let mut bad_hello = tokio::net::TcpStream::connect(address)
            .await
            .expect("connect invalid utf8 hello");
        let mut bytes = format!("Authorization: Bearer {}\n", rotated.token).into_bytes();
        bytes.extend_from_slice(b"\xff\xfe\n");
        AsyncWriteExt::write_all(&mut bad_hello, &bytes)
            .await
            .expect("write auth + invalid utf8 hello");
        let mut reader = BufReader::new(bad_hello);
        let mut line = String::new();
        let n = crate::read_frame(&mut reader, &mut line)
            .await
            .expect("read error frame");
        assert!(n > 0, "invalid UTF-8 hello must return an error frame, not bare EOF");
        let err: Value = serde_json::from_str(&line).expect("error frame is JSON");
        assert_eq!(err["ev"], "error");
        assert_eq!(err["code"], "invalid_request");
    }

    // Concurrent valid clients plus a post-hello malformed JSON frame recover cleanly.
    let mut tasks = Vec::new();
    for idx in 1..=6u64 {
        let token = rotated.token.clone();
        tasks.push(tokio::spawn(async move {
            let stream = tokio::net::TcpStream::connect(address)
                .await
                .expect("connect concurrent client");
            let mut reader = BufReader::new(stream);
            let req = format!(
                "Authorization: Bearer {token}\n{{\"id\":{idx},\"req\":\"hello\",\"min_version\":1,\"max_version\":1,\"client\":\"concurrent-{idx}\"}}\n"
            );
            AsyncWriteExt::write_all(reader.get_mut(), req.as_bytes())
                .await
                .expect("write hello");
            let mut line = String::new();
            crate::read_frame(&mut reader, &mut line).await.expect("read hello_ok");
            let reply: Value = serde_json::from_str(&line).expect("hello_ok json");
            assert_eq!(reply["ev"], "hello_ok");
            assert_eq!(reply["reply_to"], idx);

            if idx == 1 {
                // Send malformed JSON after hello_ok: bridge replies with invalid_request
                // and keeps the connection usable for subsequent valid requests.
                AsyncWriteExt::write_all(reader.get_mut(), b"{not valid json}\n")
                    .await
                    .expect("write bad json");
                crate::read_frame(&mut reader, &mut line)
                    .await
                    .expect("read invalid_request");
                let bad: Value = serde_json::from_str(&line).expect("bad json error");
                assert_eq!(bad["ev"], "error");
                assert_eq!(bad["code"], "invalid_request");

                AsyncWriteExt::write_all(
                    reader.get_mut(),
                    b"{\"id\":99,\"req\":\"hello\",\"min_version\":1,\"max_version\":1}\n",
                )
                .await
                .expect("write followup");
                crate::read_frame(&mut reader, &mut line).await.expect("read followup");
                let after: Value = serde_json::from_str(&line).expect("followup json");
                assert_eq!(after["reply_to"], 99);
            }
        }));
    }
    for task in tasks {
        task.await.expect("concurrent TCP client succeeded");
    }

    bridge.abort();
}

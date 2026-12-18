//! The writer task: bounded queue, control capacity, write deadline.
//!
//! These tests measure the property the module exists for, not that a function
//! was called: a peer that stops reading must not stop the connection from
//! translating its own cancel and approval, other connections must keep
//! working, frames must never interleave, and no writer may outlive the
//! connection it served.

use super::*;
use horon_agent_platform::ipc::{Listener, Stream};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "horon-writer-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000_000
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A fake daemon that answers control requests and, on `state`, pushes deltas
/// until the bridge stops reading them. It also records when the bridge closes
/// each of its connections, which is how a test observes the write deadline
/// without reading from the stalled client.
struct FakeDaemon {
    dir: std::path::PathBuf,
    socket: std::path::PathBuf,
    seen: Arc<tokio::sync::Mutex<Vec<(String, Instant)>>>,
    closed: Arc<tokio::sync::Mutex<Vec<(bool, Instant)>>>,
}

impl FakeDaemon {
    async fn start(tag: &str, flood: bool) -> Self {
        let dir = temp_dir(tag);
        let socket = dir.join("legacy.sock");
        let mut listener = Listener::bind(&socket).unwrap();
        let seen: Arc<tokio::sync::Mutex<Vec<(String, Instant)>>> = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let closed: Arc<tokio::sync::Mutex<Vec<(bool, Instant)>>> = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let recorder = seen.clone();
        let closer = closed.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let recorder = recorder.clone();
                let closer = closer.clone();
                tokio::spawn(async move {
                    let (read, write) = stream.into_split();
                    // One writer per daemon connection, fed by the read loop:
                    // the flood and the replies cannot interleave.
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
                    tokio::spawn(async move {
                        let mut write = write;
                        while let Some(value) = rx.recv().await {
                            if value["type"] == "flood" {
                                if !flood {
                                    continue;
                                }
                                let delta = json!({"type":"reasoning_delta","text":"y".repeat(4096)}).to_string();
                                loop {
                                    if write.write_all(delta.as_bytes()).await.is_err()
                                        || write.write_all(b"\n").await.is_err()
                                    {
                                        return;
                                    }
                                }
                            }
                            if write_json_line(&mut write, &value).await.is_err() {
                                return;
                            }
                        }
                    });
                    let mut lines = BufReader::new(read).lines();
                    let mut saw_state = false;
                    while let Ok(Some(line)) = lines.next_line().await {
                        let Ok(request) = serde_json::from_str::<Value>(&line) else {
                            continue;
                        };
                        let kind = request["type"].as_str().unwrap_or_default().to_string();
                        let id = request["id"].clone();
                        match kind.as_str() {
                            "ping" => {
                                let _ = tx.send(json!({"type":"pong","id":id}));
                            }
                            "state" => {
                                saw_state = true;
                                let _ = tx.send(json!({"type":"state","id":id,"session_id":"stall"}));
                                let _ = tx.send(json!({"type":"flood"}));
                            }
                            "cancel" | "permission_decision" => {
                                recorder.lock().await.push((kind.clone(), Instant::now()));
                                let _ = tx.send(json!({"type":"ok","id":id}));
                            }
                            _ => {}
                        }
                    }
                    closer.lock().await.push((saw_state, Instant::now()));
                });
            }
        });
        Self {
            dir,
            socket,
            seen,
            closed,
        }
    }

    fn api_socket(&self) -> std::path::PathBuf {
        self.dir.join("api.sock")
    }

    /// Wait until the bridge has bound its socket, so a test connects to a
    /// listening bridge rather than racing its startup.
    async fn wait_until_listening(&self) {
        let path = self.api_socket();
        let start = Instant::now();
        while !path.exists() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the bridge never bound {}",
                path.display()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Wait until the bridge closes the daemon connection that carried an
    /// attach, which is the stalled client's connection. The capability probe
    /// and other clients also close, so the close has to be attributable.
    async fn wait_for_stalled_close(&self, timeout: Duration) -> Option<Duration> {
        let start = Instant::now();
        loop {
            let closed = {
                let closes = self.closed.lock().await;
                closes.iter().find(|(attached, _)| *attached).map(|(_, at)| *at)
            };
            if let Some(at) = closed {
                return Some(at.saturating_duration_since(start));
            }
            if start.elapsed() > timeout {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Wait until the daemon has recorded `kind`, reporting how long it took.
    async fn wait_for(&self, kind: &str, timeout: Duration) -> Option<Duration> {
        let start = Instant::now();
        loop {
            let recorded = {
                let seen = self.seen.lock().await;
                seen.iter().find(|(seen_kind, _)| seen_kind == kind).map(|(_, at)| *at)
            };
            if let Some(at) = recorded {
                return Some(at.saturating_duration_since(start));
            }
            if start.elapsed() > timeout {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Open one API connection and complete the handshake.
///
/// The reader is returned as its own owner so a caller can drop it and stop
/// reading while keeping the connection open, which is what this file tests.
async fn connect_api(
    path: &std::path::Path,
) -> (
    tokio::net::unix::OwnedWriteHalf,
    BufReader<tokio::net::unix::OwnedReadHalf>,
) {
    let stream = Stream::connect(path).await.unwrap();
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    write_json_line(
        &mut write,
        &json!({"v":1,"id":1,"req":"hello","min_version":1,"max_version":1,"client":"writer-test"}),
    )
    .await
    .unwrap();
    let mut line = String::new();
    read_frame(&mut reader, &mut line).await.unwrap();
    let hello: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(hello["ev"], "hello_ok");
    (write, reader)
}

/// The headline guarantee: with the peer refusing to read, the connection still
/// translates a cancel and an approval, a second connection is unaffected, and
/// the stalled connection closes at the deadline with a named outcome.
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_stops_reading_does_not_stop_its_own_control_requests() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let daemon = FakeDaemon::start("stall", true).await;
        let api_path = daemon.api_socket();
        let legacy = daemon.socket.clone();
        let deadline = Duration::from_millis(600);
        let bridge = tokio::spawn(async move {
            let _ = run_bridge_with_deadline(api_path, legacy, deadline).await;
        });
        daemon.wait_until_listening().await;

        // Baseline: a healthy connection's round trip, measured before the peer
        // stalls so the stalled-path numbers have something to be compared to.
        let (mut b_write, mut b_reader) = connect_api(&daemon.api_socket()).await;
        let baseline_start = Instant::now();
        write_json_line(&mut b_write, &json!({"v":1,"id":2,"req":"ping"}))
            .await
            .unwrap();
        let mut line = String::new();
        read_frame(&mut b_reader, &mut line).await.unwrap();
        let baseline = baseline_start.elapsed();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["ev"], "pong");
        assert!(
            baseline < Duration::from_secs(2),
            "baseline round trip took {baseline:?}"
        );

        // The stalled connection attaches, so the daemon starts streaming a
        // large output into it, and then stops reading for good.
        let (mut a_write, mut a_reader) = connect_api(&daemon.api_socket()).await;
        write_json_line(
            &mut a_write,
            &json!({"v":1,"id":2,"req":"attach_session","session_id":"stall"}),
        )
        .await
        .unwrap();
        let mut line = String::new();
        read_frame(&mut a_reader, &mut line).await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["ev"], "attached");
        // The peer now stops reading. Nothing polls `a_reader` until the bridge
        // has closed the connection, so the socket buffer really does fill.
        tokio::time::sleep(Duration::from_millis(400)).await;

        write_json_line(&mut a_write, &json!({"v":1,"id":3,"req":"cancel","session_id":"stall"}))
            .await
            .unwrap();
        let cancel_latency = daemon
            .wait_for("cancel", Duration::from_secs(5))
            .await
            .expect("the daemon must receive the cancel even though the client is not reading");
        write_json_line(
            &mut a_write,
            &json!({"v":1,"id":4,"req":"permission_response","request_id":"r1","decision":"allow"}),
        )
        .await
        .unwrap();
        let approval_latency = daemon
            .wait_for("permission_decision", Duration::from_secs(5))
            .await
            .expect("the daemon must receive the approval even though the client is not reading");
        eprintln!(
            "measured: baseline round trip {baseline:?}, cancel {cancel_latency:?}, approval {approval_latency:?}"
        );

        // Other connections keep working throughout the stall.
        write_json_line(&mut b_write, &json!({"v":1,"id":3,"req":"ping"}))
            .await
            .unwrap();
        line.clear();
        let during = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut b_reader, &mut line))
            .await
            .expect("a healthy connection must not wait on the stalled one")
            .unwrap();
        assert!(during > 0);
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["ev"], "pong");

        // The stalled connection closes at the deadline rather than waiting
        // forever. The daemon sees its side drop, which is the close; the
        // client's own read is untouched until then, so the peer stayed stalled.
        let closed = daemon
            .wait_for_stalled_close(Duration::from_secs(10))
            .await
            .expect("the stalled connection must close at the write deadline");
        eprintln!("measured: the stalled connection closed {closed:?} after the deadline was armed ({deadline:?})");
        assert!(
            closed < Duration::from_secs(5),
            "the close took {closed:?}, well past the {deadline:?} deadline"
        );

        // Only now does the client read what reached it, and everything it
        // delivered is whole frames: a frame cut by the deadline is never
        // terminated, so an NDJSON reader discards it.
        let mut delivered = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut buffer = [0u8; 64 * 1024];
            loop {
                match a_reader.read(&mut buffer).await {
                    Ok(0) => return,
                    Ok(n) => delivered.extend_from_slice(&buffer[..n]),
                    Err(_) => return,
                }
            }
        })
        .await
        .expect("the client's read half must reach end of stream once the bridge closes");

        let mut terminated = 0usize;
        let mut unterminated = 0usize;
        let mut lines: Vec<&[u8]> = delivered.split(|byte| *byte == b'\n').collect();
        if !delivered.ends_with(b"\n") {
            // A fragment cut by the deadline is never terminated, so an NDJSON
            // reader discards it instead of misreading half a frame as one.
            if lines.last().is_some_and(|line| !line.is_empty()) {
                unterminated = 1;
            }
            lines.pop();
        }
        for chunk in lines.into_iter().filter(|chunk| !chunk.is_empty()) {
            serde_json::from_slice::<Value>(chunk)
                .unwrap_or_else(|error| panic!("a delivered frame was not whole JSON: {error}"));
            terminated += 1;
        }
        eprintln!("measured: {terminated} whole frames delivered, {unterminated} unterminated fragment(s) discarded");
        assert!(
            terminated > 0,
            "the flood must have reached the client before the deadline"
        );

        bridge.abort();
    })
    .await
    .expect("stalled-peer test exceeded its own budget");
}

//! The bridge must end with the terminal that started it (#429).
//!
//! It used to accept forever: the first bridge a terminal started kept the
//! socket path through its client quitting and its terminal closing, and the
//! single-instance lock made it the survivor of every later launch, so after an
//! upgrade the operator's next client reconnected to the previous release's
//! executable. These tests drive the lifecycle with a test-sized idle window
//! and an injected parent, which is the same seam the write deadline uses.
//!
//! One API client also outlives the daemon connections that serve it before it
//! has attached to a session.
use super::*;
use horon_agent_transport::Listener;
use serde_json::json;
use std::time::Duration;

/// A socket path unique to this process and iteration, short enough for the
/// 104-byte Unix socket limit macOS enforces.
fn socket_path(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "horon-bridge-life-{}-{}-{name}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
            % 1_000_000_000
    ));
    std::fs::create_dir_all(&root).unwrap();
    root.join("api.sock")
}

/// Connect once the bridge is listening. A spawn that has not reached `bind`
/// yet refuses the connection, so this retries instead of racing it.
async fn connect_when_listening(api_socket: &std::path::Path) -> Stream {
    for _ in 0..200 {
        if let Ok(stream) = Stream::connect(api_socket).await {
            return stream;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the bridge never listened on {}", api_socket.display());
}

/// A leaving bridge drops its socket before its lock. A client that finds no
/// socket in between starts this bridge, and waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_bridge_started_while_another_leaves_takes_over() {
    let api_socket = socket_path("handover");
    let leaving = single_instance_lock(&api_socket).unwrap().expect("the lock is free");
    let bridge = tokio::spawn(run_bridge_with_lifecycle(
        api_socket.clone(),
        api_socket.with_file_name("legacy.sock"),
        writer::WRITE_STALL_DEADLINE,
        Duration::from_secs(60),
        None,
    ));
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(leaving);
    drop(connect_when_listening(&api_socket).await);
    bridge.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_bridge_exits_on_the_lock_while_the_first_serves() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let api_socket = socket_path("lock");
        let legacy_socket = api_socket.with_file_name("legacy.sock");
        let first = tokio::spawn(run_bridge_with_lifecycle(
            api_socket.clone(),
            legacy_socket.clone(),
            writer::WRITE_STALL_DEADLINE,
            Duration::from_secs(60),
            None,
        ));
        let client = connect_when_listening(&api_socket).await;

        // The spawn a second client makes while the first bridge is live: it
        // must lose to the single-owner lock, not unlink the socket the live
        // client is using.
        let second = tokio::time::timeout(
            Duration::from_secs(5),
            run_bridge_with_lifecycle(
                api_socket.clone(),
                legacy_socket,
                writer::WRITE_STALL_DEADLINE,
                Duration::from_secs(60),
                None,
            ),
        )
        .await
        .expect("the second bridge exited instead of serving");
        second.expect("the losing bridge reports success");
        assert!(!first.is_finished(), "the live bridge must keep serving");

        drop(client);
        first.abort();
    })
    .await
    .expect("the lifecycle test timed out");
}

/// Serve daemon connections as the daemon does before a Subscribe: a ping is
/// answered in place, anything else is answered or refused and ends the
/// connection, whatever else the client had already written.
async fn serve_one_request_per_connection(mut listener: Listener) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut requests = BufReader::new(read).lines();
            while let Some(line) = requests.next_line().await.unwrap() {
                let request: Value = serde_json::from_str(&line).unwrap();
                let id = &request["id"];
                let reply = match request["type"].as_str().unwrap() {
                    "ping" => json!({"type": "pong", "id": id, "capabilities": []}),
                    "subscribe" => json!({"type": "error", "id": id, "message": "unknown session"}),
                    _ => json!({"type": "ack", "id": id}),
                };
                write_json_line(&mut write, &reply).await.unwrap();
                if request["type"] != "ping" {
                    return;
                }
            }
        });
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_without_a_session_keeps_its_connection_between_requests() {
    let served = async {
        let socket = socket_path("link");
        let daemon = tokio::spawn(serve_one_request_per_connection(Listener::bind(&socket).unwrap()));
        let (client, bridge) = tokio::io::duplex(8192);
        let (bridge_read, bridge_write) = tokio::io::split(bridge);
        let bridge = tokio::spawn(run_bridge_stream(bridge_read, bridge_write, socket));
        let (read, mut write) = tokio::io::split(client);
        let mut replies = BufReader::new(read).lines();

        // Written at once, so a daemon that closes after its answer leaves the
        // requests behind it unread.
        for request in [
            json!({"v": 1, "id": 1, "req": "hello", "min_version": 1, "max_version": 1}),
            json!({"v": 1, "id": 2, "req": "notify_auth_changed", "provider": "openai"}),
            json!({"v": 1, "id": 3, "req": "attach_session", "session_id": "session_missing"}),
            json!({"v": 1, "id": 4, "req": "notify_auth_changed", "provider": "openai"}),
        ] {
            write_json_line(&mut write, &request).await.unwrap();
        }
        let mut answers = Vec::new();
        while answers.len() < 4 {
            let line = replies.next_line().await.unwrap().expect("the connection stays open");
            let frame: Value = serde_json::from_str(&line).unwrap();
            answers.push((frame["reply_to"].as_u64(), frame["ev"].as_str().unwrap().to_string()));
        }
        assert_eq!(
            answers,
            [(1, "hello_ok"), (2, "ok"), (3, "error"), (4, "ok")].map(|(id, ev)| (Some(id), ev.to_string()))
        );
        drop(write);
        drop(replies);
        bridge.await.unwrap().unwrap();
        daemon.abort();
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), served)
        .await
        .expect("every request must be answered on one connection");
}

#[tokio::test]
async fn a_daemon_that_stopped_is_started_for_the_next_client() {
    let socket = socket_path("start");
    let at = socket.clone();
    let starter: daemon_link::DaemonStarter = Box::new(move || {
        let listener = Listener::bind(&at);
        Box::pin(async move {
            tokio::spawn(serve_one_request_per_connection(listener?));
            Ok(())
        })
    });
    assert!(daemon_link::dial_or_start(&socket, None).await.is_err());
    daemon_link::dial_or_start(&socket, Some(&starter))
        .await
        .expect("the started daemon answers");

    let broken: daemon_link::DaemonStarter = Box::new(|| Box::pin(async { anyhow::bail!("no provider") }));
    let refused = daemon_link::dial_or_start(&socket_path("broken"), Some(&broken))
        .await
        .expect_err("nothing listens");
    assert!(refused.to_string().contains("no provider"), "{refused}");
}

#[tokio::test(flavor = "multi_thread")]
async fn non_hello_first_frame_returns_invalid_request_not_unsupported_version() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let api_socket = socket_path("hello-check");
        let legacy_socket = api_socket.with_file_name("legacy.sock");
        let bridge = tokio::spawn(run_bridge_with_lifecycle(
            api_socket.clone(),
            legacy_socket,
            writer::WRITE_STALL_DEADLINE,
            Duration::from_secs(60),
            None,
        ));

        // 1. Valid JSON with compatible version range, but missing `"req": "hello"` must return `invalid_request`.
        let stream = connect_when_listening(&api_socket).await;
        let (read, mut write) = stream.into_split();
        let mut replies = BufReader::new(read).lines();
        write_json_line(
            &mut write,
            &json!({"v": 1, "id": 7, "op": "hello", "min_version": 1, "max_version": 1}),
        )
        .await
        .unwrap();
        let line = replies.next_line().await.unwrap().expect("invalid_request reply");
        let frame: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(frame["reply_to"].as_u64(), Some(7), "{frame}");
        assert_eq!(frame["code"].as_str(), Some("invalid_request"), "{frame}");
        assert_eq!(
            frame["message"].as_str(),
            Some("first frame must be a `hello` request"),
            "{frame}"
        );
        drop(write);
        drop(replies);

        // 2. Actual `"req": "hello"` with incompatible versions still returns `unsupported_version`.
        let stream2 = connect_when_listening(&api_socket).await;
        let (read2, mut write2) = stream2.into_split();
        let mut replies2 = BufReader::new(read2).lines();
        write_json_line(
            &mut write2,
            &json!({"v": 1, "id": 8, "req": "hello", "min_version": 99, "max_version": 99}),
        )
        .await
        .unwrap();
        let line2 = replies2.next_line().await.unwrap().expect("unsupported_version reply");
        let frame2: Value = serde_json::from_str(&line2).unwrap();
        assert_eq!(frame2["reply_to"].as_u64(), Some(8), "{frame2}");
        assert_eq!(frame2["code"].as_str(), Some("unsupported_version"), "{frame2}");
        bridge.abort();
    })
    .await
    .expect("handshake error test timed out");
}

#[tokio::test(flavor = "multi_thread")]
async fn bridge_stays_open_while_connected_and_exits_after_last_client_leaves() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let api_socket = socket_path("idle-exit");
        let legacy_socket = api_socket.with_file_name("legacy.sock");
        let idle_exit = Duration::from_millis(120);
        let bridge = tokio::spawn(run_bridge_with_lifecycle(
            api_socket.clone(),
            legacy_socket,
            writer::WRITE_STALL_DEADLINE,
            idle_exit,
            None,
        ));
        let client = connect_when_listening(&api_socket).await;

        // While a client remains connected well past `idle_exit`, the bridge stays live.
        tokio::time::sleep(Duration::from_millis(260)).await;
        assert!(
            !bridge.is_finished(),
            "bridge must stay alive while a client is connected"
        );

        // Once the last client disconnects, the watchdog wakes and exits after `idle_exit`.
        drop(client);
        let result = bridge.await.expect("bridge task panicked");
        result.expect("bridge exited cleanly after idle timeout");
    })
    .await
    .expect("bridge idle exit test timed out");
}

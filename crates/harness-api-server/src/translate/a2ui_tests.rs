use crate::run_bridge_stream;
use horon_agent_harness_api::CAPABILITY_A2UI_V1;
use horon_agent_transport::Listener;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::test(flavor = "multi_thread")]
async fn bridge_stream_gates_a2ui_negotiation_and_filters_unopted_envelopes() {
    async fn write_line<W: AsyncWriteExt + Unpin>(writer: &mut W, value: &Value) {
        let mut encoded = serde_json::to_string(value).unwrap();
        encoded.push('\n');
        writer.write_all(encoded.as_bytes()).await.unwrap();
        writer.flush().await.unwrap();
    }

    async fn read_line<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> Value {
        let mut line = String::new();
        let read = reader.read_line(&mut line).await.unwrap();
        assert!(read > 0, "unexpected EOF waiting for frame");
        serde_json::from_str(line.trim()).unwrap()
    }

    for (request_cap, daemon_supports) in [(false, true), (true, false), (true, true)] {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let root = std::env::temp_dir().join(format!("horon-a2ui-bridge-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let socket = root.join("daemon.sock");
        let mut listener = Listener::bind(&socket).unwrap();
        let (client, bridge) = tokio::io::duplex(8192);
        let (bridge_read, bridge_write) = tokio::io::split(bridge);
        let task = tokio::spawn(run_bridge_stream(bridge_read, bridge_write, socket));
        let (read, mut write) = tokio::io::split(client);
        let mut read = BufReader::new(read);

        let mut hello =
            json!({"v": 1, "id": 1, "req": "hello", "min_version": 1, "max_version": 1, "client": "a2ui-bridge-test"});
        if request_cap {
            hello["event_capabilities"] = json!([CAPABILITY_A2UI_V1]);
        }
        write_line(&mut write, &hello).await;

        let (daemon, _) = listener.accept().await.unwrap();
        let (probe, _) = listener.accept().await.unwrap();
        let mut probe = BufReader::new(probe);
        let _ping = read_line(&mut probe).await;
        let mut pong = json!({"type": "pong", "id": 0});
        if daemon_supports {
            pong["capabilities"] = json!([CAPABILITY_A2UI_V1]);
        }
        write_line(probe.get_mut(), &pong).await;
        drop(probe);

        let hello_ok = read_line(&mut read).await;
        let negotiated = request_cap && daemon_supports;
        assert_eq!(
            hello_ok["capabilities"]
                .as_array()
                .unwrap()
                .contains(&json!(CAPABILITY_A2UI_V1)),
            negotiated
        );

        let (daemon_read, mut daemon_write) = daemon.into_split();
        let mut daemon_read = BufReader::new(daemon_read);
        write_line(
            &mut write,
            &json!({"v": 1, "id": 2, "req": "attach_session", "session_id": "s1"}),
        )
        .await;
        for _ in 0..3 {
            let req = read_line(&mut daemon_read).await;
            if req["type"] == "state" {
                write_line(
                    &mut daemon_write,
                    &json!({"type": "state", "id": req["id"], "session_id": "s1"}),
                )
                .await;
            }
        }

        write_line(
            &mut daemon_write,
            &json!({
                "type": "a2ui_envelope",
                "session_id": "s1",
                "tool_call_id": "call-1",
                "sequence": 0,
                "envelope": { "version": "v0.9", "deleteSurface": { "surfaceId": "main" } },
            }),
        )
        .await;
        write_line(&mut daemon_write, &json!({"type": "text_delta", "text": "after"})).await;

        let envelopes = tokio::time::timeout(Duration::from_secs(5), async {
            let mut seen = Vec::new();
            loop {
                let frame = read_line(&mut read).await;
                match frame["ev"].as_str() {
                    Some("a2ui_envelope") => seen.push(frame),
                    Some("text_delta") => return seen,
                    _ => {}
                }
            }
        })
        .await
        .expect("stream continues even when a2ui_envelope is filtered");

        assert_eq!(envelopes.len(), usize::from(negotiated));
        write.shutdown().await.unwrap();
        task.await.unwrap().unwrap();
        drop(listener);
        std::fs::remove_dir_all(root).unwrap();
    }
}

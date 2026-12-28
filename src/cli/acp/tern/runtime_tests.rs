//! End-to-end `AcpRuntime` tests for direct Tern presentation, dynamic model
//! catalog refresh, `packages/tern-plugin` coexistence, and non-Tern isolation.

use super::super::tests::connection_core::{
    Client, daemon_pair, offer_models, prompt, scripted_daemon, start_client_with,
};
use super::super::*;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn start_client_with_profile(
    profile: AcpProfile,
    connector: Option<DaemonConnector>,
) -> (
    tokio::io::DuplexStream,
    tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
    tokio::task::JoinHandle<Result<()>>,
) {
    let (output_writer, output_reader) = tokio::io::duplex(1 << 20);
    let (input_writer, input_reader) = tokio::io::duplex(1 << 20);
    let mut runtime = AcpRuntime::new(profile, ProviderChoice::Auto, None, None, Box::new(output_writer));
    runtime.daemon_connector = connector;
    let serve = tokio::spawn(runtime.serve(input_reader));
    (input_writer, BufReader::new(output_reader).lines(), serve)
}

async fn send_frame(input: &mut tokio::io::DuplexStream, value: serde_json::Value) {
    let line = format!("{value}\n");
    input.write_all(line.as_bytes()).await.unwrap();
    input.flush().await.unwrap();
}

async fn recv_frame(output: &mut tokio::io::Lines<BufReader<tokio::io::DuplexStream>>) -> serde_json::Value {
    let line = tokio::time::timeout(Duration::from_secs(5), output.next_line())
        .await
        .expect("timeout")
        .unwrap()
        .expect("eof");
    serde_json::from_str::<serde_json::Value>(&line).unwrap()
}

async fn initialize_as(client: &mut Client, name: &str, task_transcript: bool) {
    let mut caps = json!({
        "fs": {"readTextFile": true, "writeTextFile": true},
        "terminal": true,
        "session": {"notices": {}},
    });
    if task_transcript {
        caps["_meta"] = json!({"horon-agent": {"taskTranscript": true}});
    }
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": caps,
                "clientInfo": {"name": name, "version": "1.0.5"},
            }
        }))
        .await;
    let reply = client.recv().await;
    assert_eq!(reply["result"]["protocolVersion"], 1, "{reply}");
}

#[tokio::test]
async fn direct_tern_client_subscribes_task_transcript_and_refreshes_dynamic_model_catalog_on_miss() {
    let (connector, mut daemons) = scripted_daemon();
    let mut client = start_client_with(Some(connector));
    initialize_as(&mut client, "tern", false).await;

    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "session/new",
            "params": {"cwd": "/", "mcpServers": []}
        }))
        .await;
    let mut daemon = daemons.recv().await.expect("daemon connection");
    let subscribe = daemon.recv_type("subscribe").await;
    assert_eq!(
        subscribe["acp"]["task_transcript"], true,
        "direct Tern must enable task_transcript without extended profile: {subscribe}"
    );
    daemon.emit(json!({"type": "done", "id": subscribe["id"]})).await;

    let get_history = daemon.recv_type("get_history").await;
    daemon
        .emit(json!({
            "type": "history",
            "id": get_history["id"],
            "session_id": "s-tern",
            "messages": [],
            "provider_name": "local-test",
            "provider_model": "model-a",
            "available_models": ["model-a"],
        }))
        .await;
    let approval = daemon.recv_type("set_session_approval_mode").await;
    daemon.emit(json!({"type": "ack", "id": approval["id"]})).await;

    let (_, created) = client.recv_response(json!(1)).await;
    assert_eq!(created["result"]["sessionId"], "s-tern", "{created}");
    let _commands = client.recv().await;

    // Request a dynamic model not yet in the initial History: adapter must
    // call get_model_catalog, learn model-dynamic, and apply it.
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/set_config_option",
            "params": {"sessionId": "s-tern", "configId": "model", "value": "model-dynamic"}
        }))
        .await;
    let catalog_req = daemon.recv_type("get_model_catalog").await;
    daemon
        .emit(json!({
            "type": "history",
            "id": catalog_req["id"],
            "session_id": "s-tern",
            "messages": [],
            "provider_name": "local-test",
            "provider_model": "model-a",
            "available_models": ["model-a", "model-dynamic"],
        }))
        .await;
    let set_model = daemon.recv_type("set_model").await;
    assert_eq!(set_model["model"], "model-dynamic");
    daemon
        .emit(json!({
            "type": "model_changed",
            "id": set_model["id"],
            "model": "model-dynamic",
            "provider_name": "local-test",
        }))
        .await;
    let (_, switched) = client.recv_response(json!(2)).await;
    let model_opt = switched["result"]["configOptions"]
        .as_array()
        .expect("configOptions")
        .iter()
        .find(|opt| opt["id"] == "model")
        .expect("model option");
    assert_eq!(model_opt["currentValue"], "model-dynamic");
    let _config_update = client.recv().await;
    client.close_stdin().await;
}

#[tokio::test]
async fn direct_tern_prompt_adapts_cards_emits_subagents_and_usage_without_raw_server_events() {
    let (connector, mut daemons) = scripted_daemon();
    let mut client = start_client_with(Some(connector));
    initialize_as(&mut client, "tern", false).await;

    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "session/new",
            "params": {"cwd": "/", "mcpServers": []}
        }))
        .await;
    let mut daemon = daemons.recv().await.expect("daemon");
    let sub = daemon.recv_type("subscribe").await;
    daemon.emit(json!({"type": "done", "id": sub["id"]})).await;
    let hist = daemon.recv_type("get_history").await;
    daemon
        .emit(json!({
            "type": "history",
            "id": hist["id"],
            "session_id": "s-live",
            "messages": [],
            "provider_name": "local-test",
            "provider_model": "test-a",
            "available_models": ["test-a"],
        }))
        .await;
    let approval = daemon.recv_type("set_session_approval_mode").await;
    daemon.emit(json!({"type": "ack", "id": approval["id"]})).await;
    let (_, _) = client.recv_response(json!(1)).await;
    let _commands = client.recv().await;

    client.send(prompt(json!(10), "s-live")).await;
    let msg = daemon.recv_type("message").await;
    daemon
        .emit(json!({"type": "tool_start", "id": "call-read", "name": "read"}))
        .await;
    daemon
        .emit(json!({"type": "tool_input", "id": "call-read", "delta": "{\"file_path\":\"a.rs\",\"offset\":4,\"limit\":2}"}))
        .await;
    daemon
        .emit(json!({"type": "tool_exec", "id": "call-read", "name": "read"}))
        .await;
    daemon
        .emit(json!({"type": "tool_done", "id": "call-read", "name": "read", "output": "    5#12ab:fn main() {}\n"}))
        .await;
    daemon
        .emit(json!({
            "type": "notification",
            "from_session": "background_task",
            "from_name": "Worker",
            "notification_type": {"kind": "message", "scope": "task_transcript", "tldr": "job-9"},
            "message": "hello from child\n"
        }))
        .await;
    daemon
        .emit(json!({
            "type": "available_models_updated",
            "available_models": []
        }))
        .await;
    daemon.emit(json!({"type": "tokens", "input": 60, "output": 12})).await;
    daemon.emit(json!({"type": "done", "id": msg["id"]})).await;

    let (updates, response) = client.recv_response(json!(10)).await;
    assert_eq!(response["result"]["stopReason"], "end_turn");
    assert_eq!(response["result"]["usage"]["totalTokens"], 72);
    assert!(
        updates.iter().all(|u| u["method"] != "_horon_agent/server_event"),
        "direct Tern must not emit _horon_agent/server_event: {updates:?}"
    );
    assert!(
        updates
            .iter()
            .all(|u| u["params"]["update"]["sessionUpdate"] != "config_option_update"),
        "empty available_models_updated must not emit spurious config_option_update: {updates:?}"
    );
    assert!(
        updates.iter().any(|u| {
            u["params"]["update"]["sessionUpdate"] == "tool_call_update"
                && u["params"]["update"]["content"][0]["content"]["text"] == "5\tfn main() {}\n"
        }),
        "read hashline must be adapted to tab-numbered display: {updates:?}"
    );
    assert!(
        updates.iter().any(|u| {
            u["params"]["update"]["sessionUpdate"] == "subagent_spawned"
                && u["params"]["update"]["subagentSessionId"] == "s-live/task/job-9"
        }),
        "task_transcript must spawn native subagent: {updates:?}"
    );
    assert!(
        updates.iter().any(|u| {
            u["params"]["sessionId"] == "s-live/task/job-9"
                && u["params"]["update"]["content"]["text"] == "hello from child\n"
        }),
        "child transcript chunk must target child session: {updates:?}"
    );
    client.close_stdin().await;
}

#[tokio::test]
async fn plugin_proxy_coexistence_skips_native_tern_duplication_and_non_tern_stays_untouched() {
    // 1. Tern WITH taskTranscript=true (acp.py proxy) under Extended profile:
    //    must emit _horon_agent/server_event and NOT emit duplicate native subagent_spawned or top-level usage.
    {
        let (connector, mut daemons) = scripted_daemon();
        let (mut input, mut output, serve) = start_client_with_profile(AcpProfile::Extended, Some(connector)).await;
        send_frame(
            &mut input,
            json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": {
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": {"readTextFile": true, "writeTextFile": true},
                        "terminal": true,
                        "session": {"notices": {}},
                        "_meta": {"horon-agent": {"taskTranscript": true}}
                    },
                    "clientInfo": {"name": "tern", "version": "1.0.5"},
                }
            }),
        )
        .await;
        let init = recv_frame(&mut output).await;
        assert_eq!(init["result"]["protocolVersion"], 1, "{init}");

        send_frame(
            &mut input,
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/new",
                "params": {"cwd": "/", "mcpServers": []}
            }),
        )
        .await;
        let mut daemon = daemons.recv().await.expect("daemon");
        let sub = daemon.recv_type("subscribe").await;
        assert_eq!(sub["acp"]["task_transcript"], true);
        daemon.emit(json!({"type": "done", "id": sub["id"]})).await;
        let hist = daemon.recv_type("get_history").await;
        daemon
            .emit(json!({
                "type": "history",
                "id": hist["id"],
                "session_id": "s-proxy",
                "messages": [],
                "provider_model": "test-a",
                "available_models": ["test-a"],
            }))
            .await;
        let approval = daemon.recv_type("set_session_approval_mode").await;
        daemon.emit(json!({"type": "ack", "id": approval["id"]})).await;
        loop {
            let frame = recv_frame(&mut output).await;
            if frame.get("id") == Some(&json!(1)) {
                break;
            }
        }
        let _commands = recv_frame(&mut output).await;

        send_frame(&mut input, prompt(json!(11), "s-proxy")).await;
        let msg = daemon.recv_type("message").await;
        daemon
            .emit(json!({
                "type": "notification",
                "from_session": "background_task",
                "from_name": "Worker",
                "notification_type": {"kind": "message", "scope": "task_transcript", "tldr": "job-1"},
                "message": "from proxy\n"
            }))
            .await;
        daemon.emit(json!({"type": "tokens", "input": 10, "output": 5})).await;
        daemon.emit(json!({"type": "done", "id": msg["id"]})).await;

        let mut updates = Vec::new();
        let response = loop {
            let frame = recv_frame(&mut output).await;
            if frame.get("method").is_none() && frame.get("id") == Some(&json!(11)) {
                break frame;
            }
            updates.push(frame);
        };
        assert!(
            response["result"].get("usage").is_none(),
            "proxy mode keeps top-level usage absent so acp.py adds it once: {response}"
        );
        assert!(
            updates.iter().any(|u| u["method"] == "_horon_agent/server_event"),
            "extended proxy mode must keep _horon_agent/server_event"
        );
        assert!(
            updates
                .iter()
                .all(|u| u["params"]["update"]["sessionUpdate"] != "subagent_spawned"),
            "proxy mode must not emit duplicate native subagent_spawned: {updates:?}"
        );
        drop(input);
        tokio::time::timeout(Duration::from_secs(5), serve)
            .await
            .expect("serve timeout")
            .unwrap()
            .unwrap();
    }

    // 2. Non-Tern client: zero Tern adaptations and no GetModelCatalog on unknown model.
    {
        let mut client = start_client_with(None);
        initialize_as(&mut client, "zed", false).await;
        let (session, mut daemon) = daemon_pair("s-zed");
        offer_models(&session, 1).await;
        let session = Arc::new(session);
        client
            .runtime
            .sessions
            .lock()
            .await
            .insert("s-zed".to_owned(), Arc::clone(&session));

        client
            .send(json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "session/set_config_option",
                "params": {"sessionId": "s-zed", "configId": "model", "value": "unknown-model"}
            }))
            .await;
        let (_, err_resp) = client.recv_response(json!(20)).await;
        assert_eq!(err_resp["error"]["code"], JSONRPC_INVALID_PARAMS);

        client.send(prompt(json!(21), "s-zed")).await;
        let msg = daemon.recv_type("message").await;
        daemon.emit(json!({"type": "tokens", "input": 10, "output": 5})).await;
        daemon.emit(json!({"type": "done", "id": msg["id"]})).await;
        let (_, resp) = client.recv_response(json!(21)).await;
        assert!(resp["result"].get("usage").is_none());
        assert_eq!(resp["result"]["_meta"]["horon-agent"]["usage"]["totalTokens"], 15);
        client.close_stdin().await;
    }
}

#[tokio::test]
async fn children_and_replies_outside_a_prompt_reach_tern_and_no_other_client() {
    for (name, shown) in [("tern", true), ("zed", false)] {
        let (connector, _daemons) = scripted_daemon();
        let mut client = start_client_with(Some(connector));
        initialize_as(&mut client, name, false).await;
        let (session, mut daemon) = daemon_pair("s-idle");
        client.runtime.install_session_bridge(&session);
        offer_models(&session, 1).await;
        client
            .runtime
            .sessions
            .lock()
            .await
            .insert("s-idle".to_owned(), Arc::new(session));
        let child = |event: Value| {
            json!({
                "type": "notification",
                "from_session": "background_task",
                "from_name": "Reader",
                "notification_type": {"kind": "message", "scope": "task_event", "tldr": "job1"},
                "message": event.to_string(),
            })
        };

        client.send(prompt(json!(1), "s-idle")).await;
        let message = daemon.recv_type("message").await;
        client
            .send(json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "s-idle"}}))
            .await;
        daemon.recv_type("cancel").await;
        // Emit `TurnStopped` and the child's updates back to back before the
        // prompt reads its answer so they can already be buffered in the
        // foreground channel when `EventStream::release` drains the tail.
        daemon
            .emit(json!({"type": "turn_stopped", "reason": "interrupted", "message": "cancelled"}))
            .await;
        daemon
            .emit(child(json!({"kind": "started", "prompt": "look", "background": true})))
            .await;
        daemon
            .emit(child(json!({"kind": "ended", "state": "cancelled", "result": ""})))
            .await;
        let (during_prompt, answer) = client.recv_response(json!(1)).await;
        assert_eq!(answer["result"]["stopReason"], "cancelled");

        daemon.emit(json!({"type": "done", "id": message["id"]})).await;
        // A later turn that no prompt of this client started.
        for text in ["first reply", "second reply"] {
            daemon.emit(json!({"type": "text_delta", "text": text})).await;
            daemon.emit(json!({"type": "message_end"})).await;
        }

        if shown {
            let mut updates: Vec<Value> = during_prompt
                .into_iter()
                .filter_map(|frame| frame.get("params").and_then(|p| p.get("update")).cloned())
                .collect();
            while updates.len() < 5 {
                updates.push(client.recv().await["params"]["update"].clone());
            }
            let kinds: Vec<_> = updates.iter().map(|update| update["sessionUpdate"].as_str()).collect();
            assert_eq!(
                kinds,
                [
                    Some("subagent_spawned"),
                    Some("subagent_state_update"),
                    Some("notice"),
                    Some("agent_message_chunk"),
                    Some("agent_message_chunk"),
                ]
            );
            assert_eq!(updates[3]["content"]["text"], "first reply");
            assert_ne!(updates[3]["messageId"], updates[4]["messageId"]);
        } else {
            assert!(
                tokio::time::timeout(Duration::from_millis(300), client.recv())
                    .await
                    .is_err(),
                "another client keeps its frames"
            );
        }
        client.close_stdin().await;
    }
}

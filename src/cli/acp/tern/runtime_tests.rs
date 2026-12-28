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

fn prompt_text(id: Value, session_id: &str, text: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/prompt",
        "params": {
            "sessionId": session_id,
            "prompt": [{"type": "text", "text": text}],
        }
    })
}

async fn initialize_tern_with_forms(client: &mut Client, protocol_version: u64) {
    let params = if protocol_version == 2 {
        json!({
            "protocolVersion": 2,
            "info": {"name": "tern", "version": "1.0.5"},
            "capabilities": {
                "fs": {"readTextFile": true, "writeTextFile": true},
                "terminal": true,
                "elicitation": {"form": {}},
            }
        })
    } else {
        json!({
            "protocolVersion": 1,
            "clientInfo": {"name": "tern", "version": "1.0.5"},
            "clientCapabilities": {
                "fs": {"readTextFile": true, "writeTextFile": true},
                "terminal": true,
                "elicitation": {"form": {}},
            }
        })
    };
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": params,
        }))
        .await;
    let reply = client.recv().await;
    assert_eq!(reply["result"]["protocolVersion"], protocol_version, "{reply}");
}

#[tokio::test]
async fn tern_commands_execute_runtime_and_skill_while_non_tern_forwards_slash_as_prose() {
    // 1. Tern v1: announces full catalog + second update with skills/packages,
    //    executes `/plan status` via runtime_command, expands `/skill:demo check`
    //    into a daemon message, and refuses empty `/rename` & malformed `/side --at`.
    {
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
                "session_id": "s-cmd",
                "messages": [],
                "provider_name": "local-test",
                "provider_model": "model-a",
                "available_models": ["model-a"],
            }))
            .await;
        let approval = daemon.recv_type("set_session_approval_mode").await;
        daemon.emit(json!({"type": "ack", "id": approval["id"]})).await;

        let (_, created) = client.recv_response(json!(1)).await;
        assert_eq!(created["result"]["sessionId"], "s-cmd");
        let first_cmds = client.recv().await;
        let first_names: Vec<&str> = first_cmds["params"]["update"]["availableCommands"]
            .as_array()
            .expect("first availableCommands")
            .iter()
            .filter_map(|row| row["name"].as_str())
            .collect();
        assert!(first_names.contains(&"commands") && first_names.contains(&"plan"));

        let skills_req = daemon.recv_type("runtime_command").await;
        assert_eq!(skills_req["command"], "skills");
        daemon
            .emit(json!({
                "type": "runtime_command_result",
                "id": skills_req["id"],
                "command": "skills",
                "data": {"skills": [{"name": "demo", "description": "Demo skill"}]},
                "message": "1 skill",
            }))
            .await;
        let pkg_req = daemon.recv_type("runtime_command").await;
        assert_eq!(pkg_req["command"], "package_commands");
        daemon
            .emit(json!({
                "type": "runtime_command_result",
                "id": pkg_req["id"],
                "command": "package_commands",
                "data": {"generation": 1, "commands": []},
                "message": "",
            }))
            .await;
        // The names that complete an argument.
        for (command, data) in [
            ("persona", json!({"personas": [{"selector": "editor"}]})),
            ("subagents", json!({"subagents": []})),
            ("modelpreset", json!({"presets": []})),
            ("mcp", json!({"servers": []})),
            ("dirs", json!({"additional_dirs": []})),
        ] {
            let request = daemon.recv_type("runtime_command").await;
            assert_eq!(request["command"], command);
            daemon
                .emit(json!({
                    "type": "runtime_command_result",
                    "id": request["id"],
                    "command": command,
                    "data": data,
                    "message": "",
                }))
                .await;
        }

        let second_cmds = client.recv().await;
        let second_names: Vec<&str> = second_cmds["params"]["update"]["availableCommands"]
            .as_array()
            .expect("second availableCommands")
            .iter()
            .filter_map(|row| row["name"].as_str())
            .collect();
        assert!(second_names.contains(&"skill:demo"), "{second_names:?}");
        assert!(second_names.contains(&"persona use editor"), "{second_names:?}");

        // Runtime command executes via daemon runtime_command and ends turn directly.
        client.send(prompt_text(json!(2), "s-cmd", "/plan status")).await;
        let plan_req = daemon.recv_type("runtime_command").await;
        assert_eq!(plan_req["command"], "plan");
        assert_eq!(plan_req["args"], json!(["status"]));
        daemon
            .emit(json!({
                "type": "runtime_command_result",
                "id": plan_req["id"],
                "command": "plan",
                "data": {},
                "message": "Plan mode: off",
            }))
            .await;
        let (updates, resp) = client.recv_response(json!(2)).await;
        assert_eq!(resp["result"]["stopReason"], "end_turn");
        assert!(
            updates
                .iter()
                .any(|u| u["params"]["update"]["content"]["text"] == "Plan mode: off"),
            "{updates:?}"
        );

        // Skill command expands into a daemon user message.
        client.send(prompt_text(json!(3), "s-cmd", "/skill:demo check")).await;
        let msg = daemon.recv_type("message").await;
        assert_eq!(
            msg["content"],
            "Read skill://demo and follow its instructions for this request: check"
        );
        daemon.emit(json!({"type": "done", "id": msg["id"]})).await;
        let (_, resp) = client.recv_response(json!(3)).await;
        assert_eq!(resp["result"]["stopReason"], "end_turn");

        // Without elicitation.form, bare `/rename` and malformed `/side --at m1`
        // reply with guidance rather than mutating the session or spawning a fork.
        client.send(prompt_text(json!(4), "s-cmd", "/rename")).await;
        let (updates, resp) = client.recv_response(json!(4)).await;
        assert_eq!(resp["result"]["stopReason"], "end_turn");
        assert!(
            updates.iter().any(|u| {
                u["params"]["update"]["content"]["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("/rename"))
            }),
            "{updates:?}"
        );

        client.send(prompt_text(json!(5), "s-cmd", "/side --at m1")).await;
        let (updates, resp) = client.recv_response(json!(5)).await;
        assert_eq!(resp["result"]["stopReason"], "end_turn");
        assert!(
            updates.iter().any(|u| {
                u["params"]["update"]["content"]["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("--at <message> <question>"))
            }),
            "{updates:?}"
        );

        // Bare `/export` replies with usage guidance, and `/resume --bad`
        // refuses invalid flag-like session IDs before spawning any subprocess.
        client.send(prompt_text(json!(6), "s-cmd", "/export")).await;
        let (updates, resp) = client.recv_response(json!(6)).await;
        assert_eq!(resp["result"]["stopReason"], "end_turn");
        assert!(
            updates.iter().any(|u| {
                u["params"]["update"]["content"]["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("/export"))
            }),
            "{updates:?}"
        );

        client.send(prompt_text(json!(7), "s-cmd", "/resume --bad")).await;
        let (updates, resp) = client.recv_response(json!(7)).await;
        assert_eq!(resp["result"]["stopReason"], "end_turn");
        assert!(
            updates.iter().any(|u| {
                u["params"]["update"]["content"]["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("invalid session id"))
            }),
            "{updates:?}"
        );
        client.close_stdin().await;
    }

    // 2. Non-Tern client forwards `/plan status` directly to daemon as prose.
    {
        let mut client = start_client_with(None);
        initialize_as(&mut client, "zed", false).await;
        let (session, mut daemon) = daemon_pair("s-zed-slash");
        offer_models(&session, 1).await;
        let session = Arc::new(session);
        client
            .runtime
            .sessions
            .lock()
            .await
            .insert("s-zed-slash".to_owned(), Arc::clone(&session));

        client.send(prompt_text(json!(10), "s-zed-slash", "/plan status")).await;
        let msg = daemon.recv_type("message").await;
        assert_eq!(msg["content"], "/plan status");
        daemon.emit(json!({"type": "done", "id": msg["id"]})).await;
        let (_, resp) = client.recv_response(json!(10)).await;
        assert_eq!(resp["result"]["stopReason"], "end_turn");
        client.close_stdin().await;
    }
}

#[tokio::test]
async fn tern_elicitation_accepts_declines_and_handles_empty_model_catalog() {
    let (connector, _daemons) = scripted_daemon();
    let mut client = start_client_with(Some(connector));
    initialize_tern_with_forms(&mut client, 1).await;
    let (session, mut daemon) = daemon_pair("s-elicit");
    *session.ui_state.lock().await = SessionUiState {
        model: Some("custom-model".to_owned()),
        available_models: Vec::new(),
        ..SessionUiState::default()
    };
    let session = Arc::new(session);
    client
        .runtime
        .sessions
        .lock()
        .await
        .insert("s-elicit".to_owned(), Arc::clone(&session));

    // 1. `/effort` asks via form with `oneOf`; accepting applies the chosen effort.
    client.send(prompt_text(json!(1), "s-elicit", "/effort")).await;
    let elicit = client.recv().await;
    assert_eq!(elicit["method"], "elicitation/create", "{elicit}");
    assert!(
        elicit["params"]["requestedSchema"]["properties"]["value"]["oneOf"]
            .as_array()
            .is_some_and(|opts| !opts.is_empty()),
        "{elicit}"
    );
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": elicit["id"],
            "result": {"action": "accept", "content": {"value": "high"}}
        }))
        .await;
    let set_effort = daemon.recv_type("set_reasoning_effort").await;
    assert_eq!(set_effort["effort"], "high");
    daemon
        .emit(json!({"type": "reasoning_effort_changed", "id": set_effort["id"], "effort": "high"}))
        .await;
    let (_, resp) = client.recv_response(json!(1)).await;
    assert_eq!(resp["result"]["stopReason"], "end_turn");

    // 2. Declining the form makes no daemon request and ends turn cleanly.
    client.send(prompt_text(json!(2), "s-elicit", "/effort")).await;
    let elicit = client.recv().await;
    assert_eq!(elicit["method"], "elicitation/create");
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": elicit["id"],
            "result": {"action": "decline"}
        }))
        .await;
    let (_, resp) = client.recv_response(json!(2)).await;
    assert_eq!(resp["result"]["stopReason"], "end_turn");

    // 3. Bare `/switch` when `available_models` is empty uses a text input
    //    schema (never invalid `"oneOf": []`) and switches to the typed model.
    client.send(prompt_text(json!(3), "s-elicit", "/switch")).await;
    let elicit = client.recv().await;
    assert_eq!(elicit["method"], "elicitation/create", "{elicit}");
    let field = &elicit["params"]["requestedSchema"]["properties"]["value"];
    assert!(field.get("oneOf").is_none(), "must not emit empty oneOf: {field}");
    assert_eq!(field["default"], "custom-model");
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": elicit["id"],
            "result": {"action": "accept", "content": {"value": "next-model"}}
        }))
        .await;
    let set_model = daemon.recv_type("set_model").await;
    assert_eq!(set_model["model"], "next-model");
    daemon
        .emit(json!({"type": "model_changed", "id": set_model["id"], "model": "next-model"}))
        .await;
    let (_, resp) = client.recv_response(json!(3)).await;
    assert_eq!(resp["result"]["stopReason"], "end_turn");
    client.close_stdin().await;
}

#[tokio::test]
async fn cancelling_tern_elicitation_on_v1_and_v2_sends_cancel_request_without_leaking_calls() {
    // 1. ACP v2: both `session/cancel` and `$/cancel_request` while an
    //    elicitation form is open must send `$/cancel_request` for that exact
    //    elicitation id, return -32800, and leave no stale open call behind.
    {
        let (connector, _daemons) = scripted_daemon();
        let mut client = start_client_with(Some(connector));
        initialize_tern_with_forms(&mut client, 2).await;
        let (session, _daemon) = daemon_pair("s-v2-cancel");
        let events = session.open_v2_stream();
        assert!(
            session
                .v2
                .set(Arc::new(v2::state::V2Session::new(events, PROMPT_CANCEL_BOUND)))
                .is_ok()
        );
        client.runtime.install_session_bridge(&session);
        offer_models(&session, 1).await;
        let session = Arc::new(session);
        client
            .runtime
            .sessions
            .lock()
            .await
            .insert("s-v2-cancel".to_owned(), Arc::clone(&session));
        client.runtime.start_v2_stream(&session);

        // Cancel via `session/cancel`.
        client.send(prompt_text(json!("p1"), "s-v2-cancel", "/effort")).await;
        let elicit1 = client.recv().await;
        assert_eq!(elicit1["method"], "elicitation/create", "{elicit1}");
        let elicit1_id = elicit1["id"].clone();

        client
            .send(json!({
                "jsonrpc": "2.0",
                "id": "c1",
                "method": "session/cancel",
                "params": {"sessionId": "s-v2-cancel"}
            }))
            .await;

        let mut saw_cancel_req = false;
        let mut saw_prompt_err = false;
        let mut saw_cancel_ok = false;
        while !(saw_cancel_req && saw_prompt_err && saw_cancel_ok) {
            let frame = client.recv().await;
            if frame["method"] == "$/cancel_request" && frame["params"]["requestId"] == elicit1_id {
                saw_cancel_req = true;
            } else if frame.get("id") == Some(&json!("p1")) {
                assert_eq!(frame["error"]["code"], JSONRPC_REQUEST_CANCELLED, "{frame}");
                saw_prompt_err = true;
            } else if frame.get("id") == Some(&json!("c1")) {
                assert_eq!(frame["result"], json!({}), "{frame}");
                saw_cancel_ok = true;
            }
        }

        // Cancel via `$/cancel_request` of the prompt itself.
        client.send(prompt_text(json!("p2"), "s-v2-cancel", "/effort")).await;
        let elicit2 = client.recv().await;
        assert_eq!(elicit2["method"], "elicitation/create", "{elicit2}");
        let elicit2_id = elicit2["id"].clone();
        assert_ne!(elicit2_id, elicit1_id);

        client
            .send(json!({
                "jsonrpc": "2.0",
                "method": "$/cancel_request",
                "params": {"requestId": "p2"}
            }))
            .await;
        let mut saw_cancel2 = false;
        let mut saw_prompt2_err = false;
        while !(saw_cancel2 && saw_prompt2_err) {
            let frame = client.recv().await;
            assert!(
                !(frame["method"] == "$/cancel_request" && frame["params"]["requestId"] == elicit1_id),
                "stale elicitation id must never be cancelled again: {frame}"
            );
            if frame["method"] == "$/cancel_request" && frame["params"]["requestId"] == elicit2_id {
                saw_cancel2 = true;
            } else if frame.get("id") == Some(&json!("p2")) {
                assert_eq!(frame["error"]["code"], JSONRPC_REQUEST_CANCELLED, "{frame}");
                saw_prompt2_err = true;
            }
        }
        client.close_stdin().await;
    }

    // 2. ACP v1: `session/cancel` sends `$/cancel_request` once and ends prompt cancelled.
    {
        let (connector, _daemons) = scripted_daemon();
        let mut client = start_client_with(Some(connector));
        initialize_tern_with_forms(&mut client, 1).await;
        let (session, _daemon) = daemon_pair("s-v1-cancel");
        offer_models(&session, 1).await;
        let session = Arc::new(session);
        client
            .runtime
            .sessions
            .lock()
            .await
            .insert("s-v1-cancel".to_owned(), Arc::clone(&session));

        client.send(prompt_text(json!(30), "s-v1-cancel", "/effort")).await;
        let elicit = client.recv().await;
        assert_eq!(elicit["method"], "elicitation/create");
        let elicit_id = elicit["id"].clone();

        client
            .send(json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": {"sessionId": "s-v1-cancel"}
            }))
            .await;
        let (before, resp) = client.recv_response(json!(30)).await;
        assert_eq!(resp["result"]["stopReason"], "cancelled", "{resp}");
        let cancels = before
            .iter()
            .filter(|f| f["method"] == "$/cancel_request" && f["params"]["requestId"] == elicit_id)
            .count();
        assert_eq!(cancels, 1, "expected exactly one $/cancel_request: {before:?}");

        // A follow-up `/effort` after v1 cancellation opens a fresh form and
        // cancelling it emits only the new id (proving the first call did not leak).
        client.send(prompt_text(json!(31), "s-v1-cancel", "/effort")).await;
        let elicit_next = client.recv().await;
        assert_eq!(elicit_next["method"], "elicitation/create");
        let elicit_next_id = elicit_next["id"].clone();
        assert_ne!(elicit_next_id, elicit_id);
        client
            .send(json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": {"sessionId": "s-v1-cancel"}
            }))
            .await;
        let (before_next, resp_next) = client.recv_response(json!(31)).await;
        assert_eq!(resp_next["result"]["stopReason"], "cancelled", "{resp_next}");
        assert!(
            before_next
                .iter()
                .all(|f| !(f["method"] == "$/cancel_request" && f["params"]["requestId"] == elicit_id)),
            "stale v1 elicitation id must never be cancelled again: {before_next:?}"
        );
        assert_eq!(
            before_next
                .iter()
                .filter(|f| f["method"] == "$/cancel_request" && f["params"]["requestId"] == elicit_next_id)
                .count(),
            1,
            "expected exactly one $/cancel_request for follow-up elicitation: {before_next:?}"
        );
        client.close_stdin().await;
    }
}

#[test]
fn saved_sessions_filters_by_cwd_archive_and_current_newest_first() {
    use horon_agent_time::Timestamp;
    use std::path::Path;
    let row = |id: &str, cwd: &str, ms: i64, archived: bool| super::super::session_list::ListRow {
        session_id: id.to_owned(),
        cwd: Some(cwd.to_owned()),
        title: Some(format!("title-{id}")),
        updated_at: Timestamp::from_timestamp_millis(ms).expect("ts"),
        last_active_at_ms: Some(ms),
        archived,
    };
    let rows = vec![
        row("cur", "/repo", 5_000, false),
        row("older", "/repo", 1_000, false),
        row("newer", "/repo", 3_000, false),
        row("other", "/elsewhere", 4_000, false),
        row("arch", "/repo", 2_000, true),
    ];
    let active = super::super::session_list::saved_sessions(rows.clone(), Some(Path::new("/repo")), false, "cur");
    let active_ids: Vec<&str> = active.iter().map(|(id, _, _)| id.as_str()).collect();
    assert_eq!(active_ids, vec!["newer", "older"]);

    let archived = super::super::session_list::saved_sessions(rows, Some(Path::new("/repo")), true, "cur");
    let archived_ids: Vec<&str> = archived.iter().map(|(id, _, _)| id.as_str()).collect();
    assert_eq!(archived_ids, vec!["arch"]);
}

async fn answer_session_command_refresh(
    daemon: &mut crate::cli::acp::tests::connection_core::FakeDaemon,
    skills: serde_json::Value,
    personas: serde_json::Value,
) {
    for (expected, data) in [
        ("skills", skills),
        ("package_commands", json!({"generation": 1, "commands": []})),
        ("persona", personas),
        ("subagents", json!({"subagents": []})),
        ("modelpreset", json!({"presets": []})),
        ("mcp", json!({"servers": []})),
        ("dirs", json!({"additional_dirs": []})),
    ] {
        let req = daemon.recv_type("runtime_command").await;
        assert_eq!(req["command"], expected, "unexpected refresh command: {req}");
        daemon
            .emit(json!({
                "type": "runtime_command_result",
                "id": req["id"],
                "command": expected,
                "data": data,
                "message": "",
            }))
            .await;
    }
}

#[tokio::test]
async fn bare_skills_picker_and_unknown_skill_refresh_work() {
    let (connector, _daemons) = scripted_daemon();
    let mut client = start_client_with(Some(connector));
    initialize_tern_with_forms(&mut client, 1).await;
    let (session, mut daemon) = daemon_pair("s-skills");
    offer_models(&session, 1).await;
    let session = Arc::new(session);
    client
        .runtime
        .sessions
        .lock()
        .await
        .insert("s-skills".to_owned(), Arc::clone(&session));

    // 1. Bare `/skills` refreshes session commands, shows skill picker, asks
    //    for optional request text, and sends a skill turn when accepted.
    client.send(prompt_text(json!(1), "s-skills", "/skills")).await;
    answer_session_command_refresh(
        &mut daemon,
        json!({"skills": [{"name": "demo-review", "description": "Review changes"}]}),
        json!({"personas": []}),
    )
    .await;
    // Consume the updated available_commands_update emitted by refresh_commands.
    let mut elicit_pick = client.recv().await;
    if elicit_pick["method"] == "session/update" {
        elicit_pick = client.recv().await;
    }
    assert_eq!(elicit_pick["method"], "elicitation/create", "{elicit_pick}");
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": elicit_pick["id"],
            "result": {"action": "accept", "content": {"value": "demo-review"}}
        }))
        .await;
    let elicit_req = client.recv().await;
    assert_eq!(elicit_req["method"], "elicitation/create", "{elicit_req}");
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": elicit_req["id"],
            "result": {"action": "accept", "content": {"value": "check auth"}}
        }))
        .await;
    let msg = daemon.recv_type("message").await;
    let content = msg["content"].as_str().unwrap_or("");
    assert!(
        content.contains("skill://demo-review") && content.contains("check auth"),
        "expected expanded skill message: {msg}"
    );
    daemon.emit(json!({"type": "done", "id": msg["id"]})).await;
    let (_, resp) = client.recv_response(json!(1)).await;
    assert_eq!(resp["result"]["stopReason"], "end_turn");

    // 2. `/skill:missing` refreshes skills and replies with NoSkill without
    //    sending a daemon prompt message when still absent.
    client.send(prompt_text(json!(2), "s-skills", "/skill:missing")).await;
    answer_session_command_refresh(
        &mut daemon,
        json!({"skills": [{"name": "demo-review", "description": "Review changes"}]}),
        json!({"personas": []}),
    )
    .await;
    let (updates, resp) = client.recv_response(json!(2)).await;
    assert_eq!(resp["result"]["stopReason"], "end_turn");
    assert!(
        updates.iter().any(|u| {
            u["params"]["update"]["content"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("missing"))
        }),
        "expected unknown-skill reply naming missing: {updates:?}"
    );
    client.close_stdin().await;
}

#[tokio::test]
async fn guided_persona_set_prompts_optional_value_and_decline_does_not_wipe() {
    let (connector, _daemons) = scripted_daemon();
    let mut client = start_client_with(Some(connector));
    initialize_tern_with_forms(&mut client, 1).await;
    let (session, mut daemon) = daemon_pair("s-persona");
    offer_models(&session, 1).await;
    let session = Arc::new(session);
    client
        .runtime
        .sessions
        .lock()
        .await
        .insert("s-persona".to_owned(), Arc::clone(&session));

    // 1. Guided `/persona set editor` prompts `<key>` then optional `[value]`
    //    and forwards the typed value instead of wiping the field.
    client
        .send(prompt_text(json!(1), "s-persona", "/persona set editor"))
        .await;
    let key_form = client.recv().await;
    assert_eq!(key_form["method"], "elicitation/create", "{key_form}");
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": key_form["id"],
            "result": {"action": "accept", "content": {"value": "voice.tone"}}
        }))
        .await;
    let value_form = client.recv().await;
    assert_eq!(value_form["method"], "elicitation/create", "{value_form}");
    assert_eq!(
        value_form["params"]["requestedSchema"]["required"],
        json!([]),
        "optional [value] form must allow empty submit to clear: {value_form}"
    );
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": value_form["id"],
            "result": {"action": "accept", "content": {"value": "concise"}}
        }))
        .await;
    let cmd = daemon.recv_type("runtime_command").await;
    assert_eq!(cmd["command"], "persona");
    assert_eq!(cmd["args"], json!(["set", "editor", "voice.tone", "concise"]));
    daemon
        .emit(json!({
            "type": "runtime_command_result",
            "id": cmd["id"],
            "command": "persona",
            "data": {},
            "message": "Updated voice.tone",
        }))
        .await;
    // Mutation triggers refresh_commands; answer it so the prompt finishes.
    answer_session_command_refresh(
        &mut daemon,
        json!({"skills": []}),
        json!({"personas": [{"selector": "editor"}]}),
    )
    .await;
    let (_, resp) = client.recv_response(json!(1)).await;
    assert_eq!(resp["result"]["stopReason"], "end_turn");

    // 2. Declining the `[value]` form cancels cleanly with no daemon call.
    client
        .send(prompt_text(json!(2), "s-persona", "/persona set editor"))
        .await;
    let key_form2 = client.recv().await;
    assert_eq!(key_form2["method"], "elicitation/create");
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": key_form2["id"],
            "result": {"action": "accept", "content": {"value": "voice.tone"}}
        }))
        .await;
    let value_form2 = client.recv().await;
    assert_eq!(value_form2["method"], "elicitation/create");
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": value_form2["id"],
            "result": {"action": "decline"}
        }))
        .await;
    let (_, resp2) = client.recv_response(json!(2)).await;
    assert_eq!(resp2["result"]["stopReason"], "end_turn");
    client.close_stdin().await;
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

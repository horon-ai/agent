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

pub(super) async fn initialize_as(client: &mut Client, name: &str, task_transcript: bool) {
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

async fn initialize_tern_for_launch(client: &mut Client, protocol_version: u64, with_notices: bool) {
    let mut caps = json!({
        "fs": {"readTextFile": true, "writeTextFile": true},
        "terminal": true,
    });
    if with_notices {
        caps["session"] = json!({"notices": {}});
    }
    let params = if protocol_version == 2 {
        json!({
            "protocolVersion": 2,
            "info": {"name": "tern", "version": "1.0.5"},
            "capabilities": caps,
        })
    } else {
        json!({
            "protocolVersion": 1,
            "clientInfo": {"name": "tern", "version": "1.0.5"},
            "clientCapabilities": caps,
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
async fn acp_v1_and_v2_session_new_applies_model_preset_and_exposes_custom_provider_effort() {
    for protocol_version in [1_u64, 2_u64] {
        let (connector, mut daemons) = scripted_daemon();
        let mut client = start_client_with(Some(connector));
        *client.runtime.pending_launch.lock().await = Some(launch::SessionLaunchPlan {
            model_preset: Some("astra-high".to_owned()),
            ..launch::SessionLaunchPlan::default()
        });
        initialize_tern_for_launch(&mut client, protocol_version, true).await;

        client
            .send(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/new",
                "params": {"cwd": "/", "mcpServers": []}
            }))
            .await;
        let mut daemon = daemons.recv().await.expect("daemon connection");
        let sub = daemon.recv().await;
        assert_eq!(sub["type"], "subscribe", "v{protocol_version}: {sub}");
        daemon.emit(json!({"type": "done", "id": sub["id"]})).await;

        let hist1 = daemon.recv().await;
        assert_eq!(hist1["type"], "get_history", "v{protocol_version}: {hist1}");
        daemon
            .emit(json!({
                "type": "history",
                "id": hist1["id"],
                "session_id": format!("s-preset-v{protocol_version}"),
                "messages": [],
                "provider_name": "local-test",
                "provider_model": "test-a",
                "available_models": ["test-a", "test-b"],
                "acp_protocol_version": protocol_version,
            }))
            .await;

        let preset_cmd = daemon.recv().await;
        assert_eq!(
            preset_cmd["type"], "runtime_command",
            "v{protocol_version}: {preset_cmd}"
        );
        assert_eq!(preset_cmd["command"], "modelpreset");
        assert_eq!(preset_cmd["args"], json!(["apply", "astra-high"]));
        daemon
            .emit(json!({
                "type": "runtime_command_result",
                "id": preset_cmd["id"],
                "command": "modelpreset",
                "data": {"name": "astra-high", "applied": true},
                "message": "Applied model preset 'astra-high'.",
            }))
            .await;

        let hist2 = daemon.recv().await;
        assert_eq!(hist2["type"], "get_history", "v{protocol_version}: {hist2}");
        daemon
            .emit(json!({
                "type": "history",
                "id": hist2["id"],
                "session_id": format!("s-preset-v{protocol_version}"),
                "messages": [],
                "provider_name": "local-test",
                "provider_model": "test-b",
                "available_models": ["test-a", "test-b"],
                "reasoning_effort": "high",
                "acp_protocol_version": protocol_version,
            }))
            .await;

        let approval = daemon.recv().await;
        assert_eq!(
            approval["type"], "set_session_approval_mode",
            "v{protocol_version}: {approval}"
        );
        daemon.emit(json!({"type": "ack", "id": approval["id"]})).await;

        if protocol_version == 2 {
            answer_session_command_refresh(&mut daemon, json!({"skills": []}), json!({"personas": []})).await;
        }

        let (_, created) = client.recv_response(json!(1)).await;
        let options = created["result"]["configOptions"].as_array().expect("configOptions");
        let id_key = if protocol_version == 2 { "configId" } else { "id" };
        let model_opt = options.iter().find(|opt| opt[id_key] == "model").expect("model option");
        assert_eq!(model_opt["currentValue"], "test-b", "v{protocol_version}: {created}");
        let effort_opt = options
            .iter()
            .find(|opt| opt[id_key] == "reasoning_effort")
            .expect("custom provider with reasoning_effort must expose reasoning_effort option");
        assert_eq!(effort_opt["currentValue"], "high", "v{protocol_version}: {created}");
        assert!(
            effort_opt["options"]
                .as_array()
                .is_some_and(|choices| choices.iter().any(|choice| choice["value"] == "high")),
            "v{protocol_version} effort choices must include high: {effort_opt}"
        );
        client.close_stdin().await;
    }
}

#[tokio::test]
async fn acp_launch_overrides_order_provider_profile_preset_model_and_session_commands() {
    let (connector, mut daemons) = scripted_daemon();
    let mut client = start_client_with(Some(connector));
    *client.runtime.pending_launch.lock().await = Some(launch::SessionLaunchPlan {
        provider_profile: Some("work".to_owned()),
        model_preset: Some("astra-high".to_owned()),
        model: Some("explicit-m".to_owned()),
        goal: Some(("ship launch args".to_owned(), 5_000)),
        plan: true,
        language: Some("ko".to_owned()),
        timezone: Some("Asia/Seoul".to_owned()),
        notices: vec![launch::StartupNotice::warning("initial launch warning")],
        ..launch::SessionLaunchPlan::default()
    });
    initialize_tern_for_launch(&mut client, 1, true).await;

    // 1. First session/new applies overrides in exact order and emits the startup notice.
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "session/new",
            "params": {"cwd": "/", "mcpServers": []}
        }))
        .await;
    let mut daemon1 = daemons.recv().await.expect("first daemon");
    let sub1 = daemon1.recv().await;
    assert_eq!(sub1["type"], "subscribe");
    daemon1.emit(json!({"type": "done", "id": sub1["id"]})).await;

    let hist1 = daemon1.recv().await;
    assert_eq!(hist1["type"], "get_history");
    daemon1
        .emit(json!({
            "type": "history",
            "id": hist1["id"],
            "session_id": "s-order-1",
            "messages": [],
            "provider_name": "default",
            "provider_model": "base-m",
            "available_models": ["base-m"],
        }))
        .await;

    let profile_switch = daemon1.recv().await;
    assert_eq!(
        profile_switch["type"], "set_model",
        "profile switch must run first: {profile_switch}"
    );
    assert_eq!(profile_switch["model"], "work:explicit-m");
    daemon1
        .emit(json!({
            "type": "model_changed",
            "id": profile_switch["id"],
            "model": "explicit-m",
            "provider_name": "work",
        }))
        .await;

    let preset_cmd = daemon1.recv().await;
    assert_eq!(preset_cmd["type"], "runtime_command");
    assert_eq!(preset_cmd["command"], "modelpreset");
    assert_eq!(preset_cmd["args"], json!(["apply", "astra-high"]));
    daemon1
        .emit(json!({
            "type": "runtime_command_result",
            "id": preset_cmd["id"],
            "command": "modelpreset",
            "data": {},
            "message": "ok",
        }))
        .await;

    let explicit_model = daemon1.recv().await;
    assert_eq!(
        explicit_model["type"], "set_model",
        "explicit --model must run after preset: {explicit_model}"
    );
    assert_eq!(explicit_model["model"], "explicit-m");
    daemon1
        .emit(json!({
            "type": "model_changed",
            "id": explicit_model["id"],
            "model": "explicit-m",
            "provider_name": "work",
        }))
        .await;

    for (expected_cmd, expected_args) in [
        ("goal", json!(["5000", "ship launch args"])),
        ("plan", json!(["on"])),
        ("language", json!(["session", "ko"])),
        ("timezone", json!(["session", "Asia/Seoul"])),
    ] {
        let cmd = daemon1.recv().await;
        assert_eq!(cmd["type"], "runtime_command", "expected {expected_cmd}: {cmd}");
        assert_eq!(cmd["command"], expected_cmd);
        assert_eq!(cmd["args"], expected_args);
        daemon1
            .emit(json!({
                "type": "runtime_command_result",
                "id": cmd["id"],
                "command": expected_cmd,
                "data": {},
                "message": "ok",
            }))
            .await;
    }

    let refreshed_hist = daemon1.recv().await;
    assert_eq!(refreshed_hist["type"], "get_history");
    daemon1
        .emit(json!({
            "type": "history",
            "id": refreshed_hist["id"],
            "session_id": "s-order-1",
            "messages": [],
            "provider_name": "work",
            "provider_model": "explicit-m",
            "available_models": ["explicit-m", "preset-m"],
            "reasoning_effort": "high",
        }))
        .await;

    let approval1 = daemon1.recv().await;
    assert_eq!(approval1["type"], "set_session_approval_mode");
    daemon1.emit(json!({"type": "ack", "id": approval1["id"]})).await;

    let (before_resp, created1) = client.recv_response(json!(1)).await;
    assert!(
        before_resp
            .iter()
            .all(|frame| frame["params"]["update"]["sessionUpdate"] != "notice"),
        "notices must not arrive before session/new response: {before_resp:?}"
    );
    let opts1 = created1["result"]["configOptions"].as_array().expect("configOptions");
    assert_eq!(
        opts1.iter().find(|o| o["id"] == "model").expect("model")["currentValue"],
        "explicit-m"
    );
    assert_eq!(
        opts1.iter().find(|o| o["id"] == "reasoning_effort").expect("effort")["currentValue"],
        "high"
    );

    // Answer Tern's post-response command refresh so startup notices flush immediately.
    answer_session_command_refresh(&mut daemon1, json!({"skills": []}), json!({"personas": []})).await;
    let mut saw_initial_notice = false;
    for _ in 0..4 {
        let frame = client.recv().await;
        if frame["params"]["update"]["sessionUpdate"] == "notice" {
            assert_eq!(frame["params"]["update"]["title"], "initial launch warning");
            saw_initial_notice = true;
            break;
        }
    }
    assert!(saw_initial_notice, "expected startup notice after first session/new");

    // 2. Second session/new on the same connection must NOT re-apply one-shot overrides or notices.
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": {"cwd": "/", "mcpServers": []}
        }))
        .await;
    let mut daemon2 = daemons.recv().await.expect("second daemon");
    let sub2 = daemon2.recv().await;
    assert_eq!(sub2["type"], "subscribe");
    daemon2.emit(json!({"type": "done", "id": sub2["id"]})).await;

    let hist2 = daemon2.recv().await;
    assert_eq!(hist2["type"], "get_history");
    daemon2
        .emit(json!({
            "type": "history",
            "id": hist2["id"],
            "session_id": "s-order-2",
            "messages": [],
            "provider_name": "default",
            "provider_model": "base-m",
            "available_models": ["base-m"],
        }))
        .await;

    let approval2 = daemon2.recv().await;
    assert_eq!(
        approval2["type"], "set_session_approval_mode",
        "second session/new must not re-send set_model or startup runtime commands: {approval2}"
    );
    daemon2.emit(json!({"type": "ack", "id": approval2["id"]})).await;

    let (_, created2) = client.recv_response(json!(2)).await;
    assert_eq!(created2["result"]["sessionId"], "s-order-2");
    answer_session_command_refresh(&mut daemon2, json!({"skills": []}), json!({"personas": []})).await;
    let trailing = client.barrier("after-second-session-new").await;
    assert!(
        trailing
            .iter()
            .all(|frame| frame["params"]["update"]["sessionUpdate"] != "notice"),
        "second session/new must not re-emit startup notices: {trailing:?}"
    );
    client.close_stdin().await;
}

#[tokio::test]
async fn acp_launch_unknown_preset_managed_refusal_and_unforwarded_flags_emit_notices_without_failing_session() {
    let config = crate::config::Config::default();
    let fixed_keys = |key: &str| {
        matches!(key, "provider.default_provider" | "tools.profile" | "language")
            .then(|| std::path::PathBuf::from("/etc/horon/managed.toml"))
    };
    let managed = crate::config::Managed {
        config: &config,
        file: &fixed_keys,
    };
    let payload = launch::AcpLaunchPayload {
        provider_profile: Some("forbidden-profile".to_owned()),
        tool_profile: Some("full".to_owned()),
        language: Some("ko".to_owned()),
        model_preset: Some("missing-preset".to_owned()),
        no_rules: true,
        unforwarded: vec!["--hide-thinking (TUI-only display option)".to_owned()],
        ..launch::AcpLaunchPayload::default()
    };
    let overrides = launch::AcpLaunchOverrides::from_payload_and_managed(
        payload,
        None,
        &ProviderChoice::Auto,
        None,
        &managed,
        true,
    );
    assert_eq!(
        overrides.provider_profile, None,
        "managed provider_profile must be dropped"
    );
    assert_eq!(overrides.tool_profile, None, "managed tool_profile must be dropped");
    assert_eq!(overrides.language, None, "managed language must be dropped");
    assert_eq!(overrides.model_preset.as_deref(), Some("missing-preset"));
    let plan = overrides.into_session_plan().expect("non-empty plan");

    for protocol_version in [1_u64, 2_u64] {
        for with_notices in [true, false] {
            let (connector, mut daemons) = scripted_daemon();
            let mut client = start_client_with(Some(connector));
            *client.runtime.pending_launch.lock().await = Some(plan.clone());
            initialize_tern_for_launch(&mut client, protocol_version, with_notices).await;

            client
                .send(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "session/new",
                    "params": {"cwd": "/", "mcpServers": []}
                }))
                .await;
            let mut daemon = daemons.recv().await.expect("daemon");
            let sub = daemon.recv().await;
            daemon.emit(json!({"type": "done", "id": sub["id"]})).await;
            let hist = daemon.recv().await;
            daemon
                .emit(json!({
                    "type": "history",
                    "id": hist["id"],
                    "session_id": "s-notices",
                    "messages": [],
                    "provider_name": "local-test",
                    "provider_model": "test-a",
                    "available_models": ["test-a"],
                    "acp_protocol_version": protocol_version,
                }))
                .await;

            let preset_cmd = daemon.recv().await;
            assert_eq!(preset_cmd["type"], "runtime_command");
            assert_eq!(preset_cmd["command"], "modelpreset");
            daemon
                .emit(json!({
                    "type": "error",
                    "id": preset_cmd["id"],
                    "message": "Unknown model preset: missing-preset",
                }))
                .await;

            let approval = daemon.recv().await;
            assert_eq!(approval["type"], "set_session_approval_mode");
            daemon.emit(json!({"type": "ack", "id": approval["id"]})).await;

            if protocol_version == 2 {
                answer_session_command_refresh(&mut daemon, json!({"skills": []}), json!({"personas": []})).await;
            }

            let (before_resp, created) = client.recv_response(json!(1)).await;
            assert_eq!(
                created["result"]["sessionId"], "s-notices",
                "v{protocol_version}: managed refusals and unknown preset must not fail session/new: {created}"
            );
            assert!(
                before_resp
                    .iter()
                    .all(|f| f["params"]["update"]["sessionUpdate"] != "notice"),
                "v{protocol_version}: notices must arrive after session/new response: {before_resp:?}"
            );

            if protocol_version == 1 {
                answer_session_command_refresh(&mut daemon, json!({"skills": []}), json!({"personas": []})).await;
            }
            let mut notices = Vec::new();
            if with_notices {
                for _ in 0..10 {
                    let frame = client.recv().await;
                    if frame["params"]["update"]["sessionUpdate"] == "notice" {
                        if let Some(title) = frame["params"]["update"]["title"].as_str() {
                            notices.push(title.to_owned());
                        }
                        if notices.len() >= 6 {
                            break;
                        }
                    }
                }
                assert!(
                    notices.iter().any(|t| t.contains("--provider-profile")),
                    "v{protocol_version}: expected managed provider_profile refusal notice: {notices:?}"
                );
                assert!(
                    notices.iter().any(|t| t.contains("--tool-profile")),
                    "v{protocol_version}: expected managed tool_profile refusal notice: {notices:?}"
                );
                assert!(
                    notices.iter().any(|t| t.contains("--language")),
                    "v{protocol_version}: expected managed language refusal notice: {notices:?}"
                );
                assert!(
                    notices.iter().any(|t| t.contains("--hide-thinking")),
                    "v{protocol_version}: expected unforwarded flags notice: {notices:?}"
                );
                assert!(
                    notices.iter().any(|t| t.contains("--no-rules")),
                    "v{protocol_version}: expected already-running daemon notice: {notices:?}"
                );
                assert!(
                    notices.iter().any(|t| t.contains("missing-preset")),
                    "v{protocol_version}: expected unknown preset warning notice: {notices:?}"
                );
            } else {
                if protocol_version == 1 {
                    let _cmds1 = client.recv().await;
                    let _cmds2 = client.recv().await;
                }
                let trailing = client.barrier("no-notices-client").await;
                assert!(
                    trailing
                        .iter()
                        .all(|f| f["params"]["update"]["sessionUpdate"] != "notice"),
                    "v{protocol_version}: client without session.notices must receive zero notice frames: {trailing:?}"
                );
            }
            client.close_stdin().await;
        }
    }
}

#[tokio::test]
async fn acp_nonpreset_one_shot_model_and_profile_do_not_leak_and_warn_on_failure() {
    // 1. One-shot payload with --provider-profile + --model (no preset) applies on first
    //    session/new, keeps AcpRuntime CLI defaults untouched, and does NOT send set_model
    //    on a second session/new.
    {
        let config = crate::config::Config::default();
        let no_managed = |_: &str| None;
        let managed = crate::config::Managed {
            config: &config,
            file: &no_managed,
        };
        let payload = launch::AcpLaunchPayload {
            provider_profile: Some("work".to_owned()),
            model: Some("explicit-m".to_owned()),
            ..launch::AcpLaunchPayload::default()
        };
        let plan = launch::AcpLaunchOverrides::from_payload_and_managed(
            payload,
            None,
            &ProviderChoice::Auto,
            None,
            &managed,
            false,
        )
        .into_session_plan()
        .expect("non-empty plan");

        let (connector, mut daemons) = scripted_daemon();
        let mut client = start_client_with(Some(connector));
        *client.runtime.pending_launch.lock().await = Some(plan);
        assert_eq!(client.runtime.provider_choice, ProviderChoice::Auto);
        assert_eq!(client.runtime.provider_profile, None);
        assert_eq!(client.runtime.model, None);
        initialize_tern_for_launch(&mut client, 2, true).await;

        client
            .send(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/new",
                "params": {"cwd": "/", "mcpServers": []}
            }))
            .await;
        let mut daemon1 = daemons.recv().await.expect("first daemon");
        let sub1 = daemon1.recv().await;
        assert_eq!(sub1["type"], "subscribe");
        daemon1.emit(json!({"type": "done", "id": sub1["id"]})).await;
        let hist1 = daemon1.recv().await;
        assert_eq!(hist1["type"], "get_history");
        daemon1
            .emit(json!({
                "type": "history",
                "id": hist1["id"],
                "session_id": "s-oneshot-1",
                "messages": [],
                "provider_name": "default",
                "provider_model": "base-m",
                "available_models": ["base-m"],
                "acp_protocol_version": 2,
            }))
            .await;
        let set_model = daemon1.recv().await;
        assert_eq!(set_model["type"], "set_model");
        assert_eq!(set_model["model"], "work:explicit-m");
        daemon1
            .emit(json!({
                "type": "model_changed",
                "id": set_model["id"],
                "model": "explicit-m",
                "provider_name": "work",
            }))
            .await;
        let hist1_after = daemon1.recv().await;
        assert_eq!(hist1_after["type"], "get_history");
        daemon1
            .emit(json!({
                "type": "history",
                "id": hist1_after["id"],
                "session_id": "s-oneshot-1",
                "messages": [],
                "provider_name": "work",
                "provider_model": "explicit-m",
                "available_models": ["explicit-m"],
                "acp_protocol_version": 2,
            }))
            .await;
        let approval1 = daemon1.recv().await;
        assert_eq!(approval1["type"], "set_session_approval_mode");
        daemon1.emit(json!({"type": "ack", "id": approval1["id"]})).await;
        answer_session_command_refresh(&mut daemon1, json!({"skills": []}), json!({"personas": []})).await;
        let (_, created1) = client.recv_response(json!(1)).await;
        let model1 = created1["result"]["configOptions"]
            .as_array()
            .expect("configOptions")
            .iter()
            .find(|o| o["configId"] == "model")
            .expect("model option");
        assert_eq!(model1["currentValue"], "explicit-m");

        // Second session/new must NOT re-send set_model.
        client
            .send(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/new",
                "params": {"cwd": "/", "mcpServers": []}
            }))
            .await;
        let mut daemon2 = daemons.recv().await.expect("second daemon");
        let sub2 = daemon2.recv().await;
        assert_eq!(sub2["type"], "subscribe");
        daemon2.emit(json!({"type": "done", "id": sub2["id"]})).await;
        let hist2 = daemon2.recv().await;
        assert_eq!(hist2["type"], "get_history");
        daemon2
            .emit(json!({
                "type": "history",
                "id": hist2["id"],
                "session_id": "s-oneshot-2",
                "messages": [],
                "provider_name": "default",
                "provider_model": "base-m",
                "available_models": ["base-m"],
                "acp_protocol_version": 2,
            }))
            .await;
        let approval2 = daemon2.recv().await;
        assert_eq!(
            approval2["type"], "set_session_approval_mode",
            "second session/new must not re-apply one-shot model/profile: {approval2}"
        );
        daemon2.emit(json!({"type": "ack", "id": approval2["id"]})).await;
        answer_session_command_refresh(&mut daemon2, json!({"skills": []}), json!({"personas": []})).await;
        let (_, created2) = client.recv_response(json!(2)).await;
        let model2 = created2["result"]["configOptions"]
            .as_array()
            .expect("configOptions")
            .iter()
            .find(|o| o["configId"] == "model")
            .expect("model option");
        assert_eq!(model2["currentValue"], "base-m");
        client.close_stdin().await;
    }

    // 2. Failing one-shot payload --model (without --model-preset) against a usable session
    //    succeeds and emits a post-response warning notice instead of aborting session/new.
    {
        let (connector, mut daemons) = scripted_daemon();
        let mut client = start_client_with(Some(connector));
        *client.runtime.pending_launch.lock().await = Some(launch::SessionLaunchPlan {
            model: Some("nonexistent-model".to_owned()),
            ..launch::SessionLaunchPlan::default()
        });
        initialize_tern_for_launch(&mut client, 2, true).await;

        client
            .send(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/new",
                "params": {"cwd": "/", "mcpServers": []}
            }))
            .await;
        let mut daemon = daemons.recv().await.expect("daemon");
        let sub = daemon.recv().await;
        daemon.emit(json!({"type": "done", "id": sub["id"]})).await;
        let hist = daemon.recv().await;
        daemon
            .emit(json!({
                "type": "history",
                "id": hist["id"],
                "session_id": "s-bad-model",
                "messages": [],
                "provider_name": "local-test",
                "provider_model": "test-a",
                "available_models": ["test-a"],
                "acp_protocol_version": 2,
            }))
            .await;
        let set_model = daemon.recv().await;
        assert_eq!(set_model["type"], "set_model");
        assert_eq!(set_model["model"], "nonexistent-model");
        daemon
            .emit(json!({
                "type": "model_changed",
                "id": set_model["id"],
                "model": "",
                "error": "Unknown model: nonexistent-model",
            }))
            .await;
        let approval = daemon.recv().await;
        assert_eq!(approval["type"], "set_session_approval_mode");
        daemon.emit(json!({"type": "ack", "id": approval["id"]})).await;
        answer_session_command_refresh(&mut daemon, json!({"skills": []}), json!({"personas": []})).await;

        let (before_resp, created) = client.recv_response(json!(1)).await;
        assert_eq!(created["result"]["sessionId"], "s-bad-model", "{created}");
        assert!(
            before_resp
                .iter()
                .all(|f| f["params"]["update"]["sessionUpdate"] != "notice"),
            "notice must follow session/new response: {before_resp:?}"
        );
        let notice = client.recv().await;
        assert_eq!(notice["params"]["update"]["sessionUpdate"], "notice", "{notice}");
        assert_eq!(notice["params"]["update"]["severity"], "warning");
        assert!(
            notice["params"]["update"]["title"]
                .as_str()
                .is_some_and(|t| t.contains("nonexistent-model")),
            "notice must name the failing model: {notice}"
        );
        client.close_stdin().await;
    }

    // 3. Failing one-shot payload --provider-profile (no default_model, no --model-preset)
    //    against a usable session succeeds and emits a post-response warning notice.
    {
        let (connector, mut daemons) = scripted_daemon();
        let mut client = start_client_with(Some(connector));
        *client.runtime.pending_launch.lock().await = Some(launch::SessionLaunchPlan {
            provider_profile: Some("unconfigured-profile".to_owned()),
            ..launch::SessionLaunchPlan::default()
        });
        initialize_tern_for_launch(&mut client, 2, true).await;

        client
            .send(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/new",
                "params": {"cwd": "/", "mcpServers": []}
            }))
            .await;
        let mut daemon = daemons.recv().await.expect("daemon");
        let sub = daemon.recv().await;
        daemon.emit(json!({"type": "done", "id": sub["id"]})).await;
        let hist = daemon.recv().await;
        daemon
            .emit(json!({
                "type": "history",
                "id": hist["id"],
                "session_id": "s-bad-profile",
                "messages": [],
                "provider_name": "local-test",
                "provider_model": "test-a",
                "available_models": ["test-a"],
                "acp_protocol_version": 2,
            }))
            .await;
        let approval = daemon.recv().await;
        assert_eq!(approval["type"], "set_session_approval_mode");
        daemon.emit(json!({"type": "ack", "id": approval["id"]})).await;
        answer_session_command_refresh(&mut daemon, json!({"skills": []}), json!({"personas": []})).await;

        let (_, created) = client.recv_response(json!(1)).await;
        assert_eq!(created["result"]["sessionId"], "s-bad-profile", "{created}");
        let notice = client.recv().await;
        assert_eq!(notice["params"]["update"]["sessionUpdate"], "notice", "{notice}");
        assert_eq!(notice["params"]["update"]["severity"], "warning");
        assert!(
            notice["params"]["update"]["title"]
                .as_str()
                .is_some_and(|t| t.contains("unconfigured-profile")),
            "notice must name the failing provider profile: {notice}"
        );
        client.close_stdin().await;
    }
}

#[tokio::test]
async fn acp_session_load_applies_explicit_model_preset_while_reattach_does_not() {
    let (connector, mut daemons) = scripted_daemon();
    let mut client = start_client_with(Some(connector));
    *client.runtime.pending_launch.lock().await = Some(launch::SessionLaunchPlan {
        model_preset: Some("astra-high".to_owned()),
        ..launch::SessionLaunchPlan::default()
    });
    initialize_tern_for_launch(&mut client, 1, true).await;

    // 1. session/load consumes pending_launch, applies the preset, and returns updated configOptions.
    client
        .send(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "session/load",
            "params": {"sessionId": "s-resumed", "cwd": "/", "mcpServers": []}
        }))
        .await;
    let mut daemon1 = daemons.recv().await.expect("attach daemon");
    let sub1 = daemon1.recv().await;
    assert_eq!(sub1["type"], "subscribe");
    assert_eq!(sub1["target_session_id"], "s-resumed");
    daemon1
        .emit(json!({
            "type": "history",
            "id": sub1["id"],
            "session_id": "s-resumed",
            "messages": [],
            "provider_name": "local-test",
            "provider_model": "test-a",
            "available_models": ["test-a", "test-b"],
        }))
        .await;
    daemon1.emit(json!({"type": "done", "id": sub1["id"]})).await;

    let approval1 = daemon1.recv().await;
    assert_eq!(approval1["type"], "set_session_approval_mode");
    daemon1.emit(json!({"type": "ack", "id": approval1["id"]})).await;

    let preset_cmd = daemon1.recv().await;
    assert_eq!(preset_cmd["type"], "runtime_command");
    assert_eq!(preset_cmd["command"], "modelpreset");
    assert_eq!(preset_cmd["args"], json!(["apply", "astra-high"]));
    daemon1
        .emit(json!({
            "type": "runtime_command_result",
            "id": preset_cmd["id"],
            "command": "modelpreset",
            "data": {},
            "message": "Applied model preset 'astra-high'.",
        }))
        .await;

    let refreshed = daemon1.recv().await;
    assert_eq!(refreshed["type"], "get_history");
    daemon1
        .emit(json!({
            "type": "history",
            "id": refreshed["id"],
            "session_id": "s-resumed",
            "messages": [],
            "provider_name": "local-test",
            "provider_model": "test-b",
            "available_models": ["test-a", "test-b"],
            "reasoning_effort": "high",
        }))
        .await;

    let (_, loaded) = client.recv_response(json!(1)).await;
    let opts = loaded["result"]["configOptions"].as_array().expect("configOptions");
    assert_eq!(
        opts.iter().find(|o| o["id"] == "model").expect("model")["currentValue"],
        "test-b"
    );
    assert_eq!(
        opts.iter().find(|o| o["id"] == "reasoning_effort").expect("effort")["currentValue"],
        "high"
    );
    answer_session_command_refresh(&mut daemon1, json!({"skills": []}), json!({"personas": []})).await;
    let _cmds1 = client.recv().await;
    let _cmds2 = client.recv().await;

    // 2. Simulate daemon restart/disconnect: reattach.rs must NOT re-apply launch overrides
    //    even if a pending_launch sentinel were present.
    drop(daemon1);
    let session_handle = client
        .runtime
        .sessions
        .lock()
        .await
        .get("s-resumed")
        .cloned()
        .expect("session tracked");
    for _ in 0..50 {
        if session_handle.is_closed() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(session_handle.is_closed(), "session pump must detect daemon disconnect");

    *client.runtime.pending_launch.lock().await = Some(launch::SessionLaunchPlan {
        model_preset: Some("must-not-run-on-reattach".to_owned()),
        ..launch::SessionLaunchPlan::default()
    });

    client.send(prompt(json!(2), "s-resumed")).await;
    let mut daemon2 = daemons.recv().await.expect("reattach daemon");
    let sub2 = daemon2.recv().await;
    assert_eq!(sub2["type"], "subscribe");
    assert_eq!(sub2["target_session_id"], "s-resumed");
    daemon2
        .emit(json!({
            "type": "history",
            "id": sub2["id"],
            "session_id": "s-resumed",
            "messages": [],
            "provider_name": "local-test",
            "provider_model": "test-b",
            "available_models": ["test-a", "test-b"],
            "reasoning_effort": "high",
        }))
        .await;
    daemon2.emit(json!({"type": "done", "id": sub2["id"]})).await;

    let approval2 = daemon2.recv().await;
    assert_eq!(approval2["type"], "set_session_approval_mode");
    daemon2.emit(json!({"type": "ack", "id": approval2["id"]})).await;

    let msg = daemon2.recv().await;
    assert_eq!(
        msg["type"], "message",
        "reattach must proceed directly to prompt without re-applying modelpreset: {msg}"
    );
    daemon2.emit(json!({"type": "done", "id": msg["id"]})).await;
    let (_, prompt_resp) = client.recv_response(json!(2)).await;
    assert_eq!(prompt_resp["result"]["stopReason"], "end_turn");
    assert_eq!(
        client
            .runtime
            .pending_launch
            .lock()
            .await
            .as_ref()
            .and_then(|p| p.model_preset.as_deref()),
        Some("must-not-run-on-reattach"),
        "reattach must not consume pending_launch"
    );
    client.close_stdin().await;
}

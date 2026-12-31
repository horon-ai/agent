//! End-to-end `AcpRuntime` tests for Tern launch overrides, model presets,
//! session load vs. reattach, and startup notices.

use super::super::tests::connection_core::{Client, prompt, scripted_daemon, start_client_with};
use super::super::*;
use super::runtime_tests::answer_session_command_refresh;
use serde_json::json;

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

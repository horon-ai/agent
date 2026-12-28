use super::*;
use serde_json::json;
use std::collections::VecDeque;

/// Answers each provider call with the next scripted response.
#[derive(Clone, Default)]
struct ScriptedToolProvider {
    script: Arc<std::sync::Mutex<VecDeque<Vec<StreamEvent>>>>,
}

impl ScriptedToolProvider {
    fn push_tool_call(&self, call_id: &str, tool: &str, input: serde_json::Value) {
        let mut script = self.script.lock().expect("script");
        script.push_back(vec![
            StreamEvent::ToolUseStart {
                id: call_id.to_string(),
                name: tool.to_string(),
            },
            StreamEvent::ToolInputDelta(input.to_string()),
            StreamEvent::ToolUseEnd,
            StreamEvent::MessageEnd {
                stop_reason: Some("tool_use".to_string()),
            },
        ]);
        script.push_back(vec![
            StreamEvent::TextDelta("tool round finished".to_string()),
            StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".to_string()),
            },
        ]);
    }
}

#[async_trait]
impl Provider for ScriptedToolProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let events = self.script.lock().expect("script").pop_front().unwrap_or_else(|| {
            vec![
                StreamEvent::TextDelta("nothing scripted".to_string()),
                StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".to_string()),
                },
            ]
        });
        Ok(Box::pin(stream::iter(events.into_iter().map(Ok))))
    }

    fn name(&self) -> &str {
        "scripted-tool"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

async fn send_line(writer: &mut crate::transport::WriteHalf, value: serde_json::Value) {
    writer.write_all(format!("{value}\n").as_bytes()).await.unwrap();
}

/// Read events until `stop` matches, failing on any permission request.
async fn until_without_prompt(
    reader: &mut BufReader<crate::transport::ReadHalf>,
    stop: impl Fn(&ServerEvent) -> bool,
) -> ServerEvent {
    read_until(reader, stop, true).await
}

async fn read_until(
    reader: &mut BufReader<crate::transport::ReadHalf>,
    stop: impl Fn(&ServerEvent) -> bool,
    forbid_prompt: bool,
) -> ServerEvent {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let mut line = String::new();
            assert!(
                reader.read_line(&mut line).await.unwrap() > 0,
                "the daemon closed the stream"
            );
            let event: ServerEvent = serde_json::from_str(&line).unwrap();
            if forbid_prompt && matches!(event, ServerEvent::ToolPermissionRequested { .. }) {
                panic!("no permission request may reach the editor here, got {event:?}");
            }
            if stop(&event) {
                return event;
            }
        }
    })
    .await
    .expect("daemon event timeout")
}

/// Manual QA on the real connection loop: an ACP connection in mode "write"
/// is asked before a shell call and its answer decides whether the call runs;
/// a file write runs without asking; a plain connection's turn on the same
/// session is never routed to the editor.
#[tokio::test]
async fn acp_permission_bridge_round_trip_and_plain_turn_never_prompts() {
    let _lock = crate::storage::lock_test_env();
    let home = IsolatedReloadRecoveryEnv::new();
    crate::config::invalidate_config_cache();
    let work = home._home.path().to_path_buf();
    let provider = ScriptedToolProvider::default();
    let provider_template: Arc<dyn Provider> = Arc::new(provider.clone());

    let sessions: SessionAgents = Arc::new(RwLock::new(HashMap::new()));
    let global_session_id = Arc::new(RwLock::new(String::new()));
    let client_count = Arc::new(RwLock::new(0usize));
    let client_connections = Arc::new(RwLock::new(HashMap::new()));
    let swarm_members = Arc::new(RwLock::new(HashMap::new()));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::new()));
    let plan_proposals = Arc::new(RwLock::new(HashMap::new()));
    let swarm_plans = Arc::new(RwLock::new(HashMap::new()));
    let swarm_coordinators = Arc::new(RwLock::new(HashMap::new()));
    let file_touch = FileTouchService::new();
    let event_history = Arc::new(RwLock::new(std::collections::VecDeque::new()));
    let event_counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (swarm_event_tx, _) = broadcast::channel(8);
    let (global_event_tx, _) = broadcast::channel(8);
    let global_is_processing = Arc::new(RwLock::new(false));
    let shutdown_signals = Arc::new(RwLock::new(HashMap::new()));
    let soft_interrupt_queues: SessionInterruptQueues = Arc::new(RwLock::new(HashMap::new()));
    let mcp_pool = Arc::new(crate::mcp::SharedMcpPool::from_default_config());

    let connect = || {
        let (server_stream, client_stream) = crate::transport::Stream::pair().expect("socket pair");
        let server_task = tokio::spawn(handle_client(
            server_stream,
            Arc::clone(&sessions),
            global_event_tx.clone(),
            provider_template.clone(),
            global_is_processing.clone(),
            global_session_id.clone(),
            client_count.clone(),
            Arc::clone(&client_connections),
            swarm_members.clone(),
            swarms_by_id.clone(),
            plan_proposals.clone(),
            swarm_plans.clone(),
            swarm_coordinators.clone(),
            file_touch.clone(),
            event_history.clone(),
            event_counter.clone(),
            swarm_event_tx.clone(),
            "horon-agent-test".to_string(),
            "🧪".to_string(),
            mcp_pool.clone(),
            shutdown_signals.clone(),
            soft_interrupt_queues.clone(),
            AwaitMembersRuntime::default(),
            SwarmMutationRuntime::default(),
            std::time::Duration::ZERO,
        ));
        (server_task, client_stream)
    };

    let (acp_task, acp_stream) = connect();
    let (acp_reader, mut acp) = acp_stream.into_split();
    let mut acp_reader = BufReader::new(acp_reader);
    send_line(
        &mut acp,
        json!({
            "type": "subscribe",
            "id": 1,
            "working_dir": work,
            "acp": {"client_capabilities": {}, "permission_requests": true},
        }),
    )
    .await;
    until_without_prompt(&mut acp_reader, |event| matches!(event, ServerEvent::Done { id: 1 })).await;
    let session_id = sessions
        .read()
        .await
        .keys()
        .next()
        .expect("a subscribed session")
        .clone();

    send_line(
        &mut acp,
        json!({"type": "set_session_approval_mode", "id": 2, "mode": "all"}),
    )
    .await;
    let refused = until_without_prompt(&mut acp_reader, |event| {
        matches!(event, ServerEvent::Ack { id: 2 } | ServerEvent::Error { id: 2, .. })
    })
    .await;
    assert!(
        matches!(refused, ServerEvent::Error { ref message, .. } if message.contains("use `off` or `write`")),
        "{refused:?}"
    );
    send_line(
        &mut acp,
        json!({"type": "set_session_approval_mode", "id": 3, "mode": "write"}),
    )
    .await;
    let accepted = until_without_prompt(&mut acp_reader, |event| {
        matches!(event, ServerEvent::Ack { id: 3 } | ServerEvent::Error { id: 3, .. })
    })
    .await;
    assert!(matches!(accepted, ServerEvent::Ack { id: 3 }), "{accepted:?}");

    // Approve: the shell call waits for the editor, then runs.
    let approved_marker = work.join("approved.marker");
    provider.push_tool_call(
        "call-approve",
        "bash",
        json!({"command": format!("touch '{}'", approved_marker.display()), "intent": "qa"}),
    );
    send_line(&mut acp, json!({"type": "message", "id": 10, "content": "approve run"})).await;
    let request = read_until(
        &mut acp_reader,
        |event| matches!(event, ServerEvent::ToolPermissionRequested { .. }),
        false,
    )
    .await;
    let ServerEvent::ToolPermissionRequested {
        request_id,
        tool_name,
        tool_call_id,
        ..
    } = request
    else {
        unreachable!()
    };
    assert_eq!(tool_name, "bash");
    assert_eq!(tool_call_id, "call-approve");
    assert!(!approved_marker.exists(), "the shell call waits for the editor");
    send_line(
        &mut acp,
        json!({"type": "permission_decision", "id": 11, "request_id": request_id, "decision": "allow"}),
    )
    .await;
    let done = until_without_prompt(&mut acp_reader, |event| {
        matches!(event, ServerEvent::Done { id: 10 } | ServerEvent::Error { id: 11, .. })
    })
    .await;
    assert!(matches!(done, ServerEvent::Done { id: 10 }), "{done:?}");
    assert!(approved_marker.exists(), "the approved shell call ran");
    send_line(
        &mut acp,
        json!({"type": "permission_decision", "id": 12, "request_id": request_id, "decision": "deny"}),
    )
    .await;
    // The connection loop acknowledges a decision on receipt; the refusal
    // follows as an error for the same id.
    let repeated = until_without_prompt(&mut acp_reader, |event| {
        matches!(event, ServerEvent::Error { id: 12, .. })
    })
    .await;
    assert!(
        matches!(repeated, ServerEvent::Error { ref message, .. } if message.contains("already decided")),
        "a second answer is refused: {repeated:?}"
    );

    // Deny: the shell call never runs.
    let denied_marker = work.join("denied.marker");
    provider.push_tool_call(
        "call-deny",
        "bash",
        json!({"command": format!("touch '{}'", denied_marker.display()), "intent": "qa"}),
    );
    send_line(&mut acp, json!({"type": "message", "id": 20, "content": "deny run"})).await;
    let request = read_until(
        &mut acp_reader,
        |event| matches!(event, ServerEvent::ToolPermissionRequested { .. }),
        false,
    )
    .await;
    let ServerEvent::ToolPermissionRequested { request_id, .. } = request else {
        unreachable!()
    };
    send_line(
        &mut acp,
        json!({"type": "permission_decision", "id": 21, "request_id": request_id, "decision": "deny"}),
    )
    .await;
    until_without_prompt(&mut acp_reader, |event| matches!(event, ServerEvent::Done { id: 20 })).await;
    assert!(!denied_marker.exists(), "a denied shell call never runs");

    // A plain read runs in write mode without asking, while file mutations prompt.
    let readable = work.join("readable.txt");
    std::fs::write(&readable, "from the editor workspace").expect("seed workspace file");
    provider.push_tool_call(
        "call-read",
        "read",
        json!({"file_path": readable.display().to_string(), "intent": "qa"}),
    );
    send_line(&mut acp, json!({"type": "message", "id": 30, "content": "read run"})).await;
    until_without_prompt(&mut acp_reader, |event| matches!(event, ServerEvent::Done { id: 30 })).await;

    // A plain connection's turn on the same session never reaches the editor
    // and does not inherit the editor's "write" mode.
    let (plain_task, plain_stream) = connect();
    let (plain_reader, mut plain) = plain_stream.into_split();
    let mut plain_reader = BufReader::new(plain_reader);
    send_line(
        &mut plain,
        json!({"type": "subscribe", "id": 50, "working_dir": work, "target_session_id": session_id}),
    )
    .await;
    until_without_prompt(&mut plain_reader, |event| matches!(event, ServerEvent::Done { id: 50 })).await;
    let plain_marker = work.join("plain.marker");
    provider.push_tool_call(
        "call-plain",
        "bash",
        json!({"command": format!("touch '{}'", plain_marker.display()), "intent": "qa"}),
    );
    send_line(&mut plain, json!({"type": "message", "id": 51, "content": "plain run"})).await;
    until_without_prompt(&mut plain_reader, |event| matches!(event, ServerEvent::Done { id: 51 })).await;
    until_without_prompt(&mut acp_reader, |event| matches!(event, ServerEvent::Done { id: 51 })).await;
    assert!(
        plain_marker.exists(),
        "the plain turn uses the configured mode (off), not the editor's write mode"
    );

    // Disconnecting the editor withdraws its bridge and its mode.
    sessions.write().await.clear();
    drop(acp);
    drop(acp_reader);
    tokio::time::timeout(Duration::from_secs(10), acp_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!crate::tool::approval_override::is_installed(&session_id));
    assert!(crate::tool::permission_bridge::bridge_for_connection(&session_id, "any").is_none());
    assert!(!crate::tool::acp_session::is_acp(&session_id));
    drop(plain);
    drop(plain_reader);
    tokio::time::timeout(Duration::from_secs(10), plain_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
#[expect(
    clippy::await_holding_lock,
    reason = "HORON_HOME is process-global; tests serialize env access under lock_test_env"
)]
async fn interactive_client_blocks_for_decision_and_allow_always_persists_tool_grant() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("isolated agent home");
    let runtime = tempfile::tempdir().expect("isolated runtime dir");
    let work = home.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let prev_home = std::env::var_os("HORON_HOME");
    let prev_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
    std::fs::write(home.path().join("config.toml"), "[tools]\napproval_mode = \"write\"\n").unwrap();
    crate::env::set_var("HORON_HOME", home.path());
    crate::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime.path());
    crate::config::invalidate_config_cache();

    let run = async {
        let provider = ScriptedToolProvider::default();
        let provider_template: Arc<dyn Provider> = Arc::new(provider.clone());
        let sessions: SessionAgents = Arc::new(RwLock::new(HashMap::new()));
        let global_session_id = Arc::new(RwLock::new(String::new()));
        let client_count = Arc::new(RwLock::new(0usize));
        let client_connections = Arc::new(RwLock::new(HashMap::new()));
        let swarm_members = Arc::new(RwLock::new(HashMap::new()));
        let swarms_by_id = Arc::new(RwLock::new(HashMap::new()));
        let plan_proposals = Arc::new(RwLock::new(HashMap::new()));
        let swarm_plans = Arc::new(RwLock::new(HashMap::new()));
        let swarm_coordinators = Arc::new(RwLock::new(HashMap::new()));
        let file_touch = FileTouchService::new();
        let event_history = Arc::new(RwLock::new(std::collections::VecDeque::new()));
        let event_counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (swarm_event_tx, _) = broadcast::channel(8);
        let (global_event_tx, _) = broadcast::channel(8);
        let global_is_processing = Arc::new(RwLock::new(false));
        let shutdown_signals = Arc::new(RwLock::new(HashMap::new()));
        let soft_interrupt_queues: SessionInterruptQueues = Arc::new(RwLock::new(HashMap::new()));
        let mcp_pool = Arc::new(crate::mcp::SharedMcpPool::from_default_config());

        let (server_stream, client_stream) = crate::transport::Stream::pair().expect("socket pair");
        let task = tokio::spawn(handle_client(
            server_stream,
            Arc::clone(&sessions),
            global_event_tx,
            provider_template,
            global_is_processing,
            global_session_id,
            client_count,
            client_connections,
            swarm_members,
            swarms_by_id,
            plan_proposals,
            swarm_plans,
            swarm_coordinators,
            file_touch,
            event_history,
            event_counter,
            swarm_event_tx,
            "horon-agent-test".to_string(),
            "test".to_string(),
            mcp_pool,
            shutdown_signals,
            soft_interrupt_queues,
            AwaitMembersRuntime::default(),
            SwarmMutationRuntime::default(),
            Duration::ZERO,
        ));
        let (reader, mut writer) = client_stream.into_split();
        let mut reader = BufReader::new(reader);

        send_line(
            &mut writer,
            json!({
                "type": "subscribe",
                "id": 1,
                "working_dir": work,
                "supports_permission_requests": true,
            }),
        )
        .await;
        until_without_prompt(&mut reader, |event| matches!(event, ServerEvent::Done { id: 1 })).await;

        let marker1 = work.join("interactive-1.marker");
        provider.push_tool_call(
            "call-interactive-1",
            "bash",
            json!({"command": format!("touch '{}'", marker1.display()), "intent": "qa"}),
        );
        send_line(&mut writer, json!({"type": "message", "id": 10, "content": "first"})).await;
        let pending = until_without_prompt(&mut reader, |event| {
            matches!(event, ServerEvent::ApprovalPending { .. })
        })
        .await;
        let ServerEvent::ApprovalPending { request_id, .. } = pending else {
            unreachable!()
        };
        assert!(!marker1.exists(), "bash must block until interactive client answers");

        send_line(
            &mut writer,
            json!({"type": "permission_decision", "id": 11, "request_id": request_id, "decision": "allow_always"}),
        )
        .await;
        until_without_prompt(&mut reader, |event| matches!(event, ServerEvent::Done { id: 10 })).await;
        assert!(marker1.exists(), "allow_always must let the blocked tool finish");

        let marker2 = work.join("interactive-2.marker");
        provider.push_tool_call(
            "call-interactive-2",
            "bash",
            json!({"command": format!("touch '{}'", marker2.display()), "intent": "qa"}),
        );
        send_line(&mut writer, json!({"type": "message", "id": 20, "content": "second"})).await;
        let done2 = until_without_prompt(&mut reader, |event| {
            if matches!(event, ServerEvent::ApprovalPending { .. }) {
                panic!("subsequent bash call in same workspace must reuse persisted tool grant: {event:?}");
            }
            matches!(event, ServerEvent::Done { id: 20 })
        })
        .await;
        assert!(matches!(done2, ServerEvent::Done { id: 20 }));
        assert!(marker2.exists(), "second bash call must execute automatically");

        sessions.write().await.clear();
        drop(writer);
        drop(reader);
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    };
    run.await;

    match prev_home {
        Some(v) => crate::env::set_var("HORON_HOME", v),
        None => crate::env::remove_var("HORON_HOME"),
    }
    match prev_runtime {
        Some(v) => crate::env::set_var("HORON_AGENT_RUNTIME_DIR", v),
        None => crate::env::remove_var("HORON_AGENT_RUNTIME_DIR"),
    }
    crate::config::Config::invalidate_cache();
}

#[tokio::test]
#[expect(
    clippy::await_holding_lock,
    reason = "HORON_HOME is process-global; tests serialize env access under lock_test_env"
)]
async fn non_acp_owner_disconnect_fails_over_live_approval_to_surviving_sibling_client() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("isolated agent home");
    let runtime = tempfile::tempdir().expect("isolated runtime dir");
    let work = home.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let prev_home = std::env::var_os("HORON_HOME");
    let prev_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
    std::fs::write(home.path().join("config.toml"), "[tools]\napproval_mode = \"write\"\n").unwrap();
    crate::env::set_var("HORON_HOME", home.path());
    crate::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime.path());
    crate::config::invalidate_config_cache();

    let run = async {
        let provider = ScriptedToolProvider::default();
        let provider_template: Arc<dyn Provider> = Arc::new(provider.clone());
        let sessions: SessionAgents = Arc::new(RwLock::new(HashMap::new()));
        let global_session_id = Arc::new(RwLock::new(String::new()));
        let client_count = Arc::new(RwLock::new(0usize));
        let client_connections = Arc::new(RwLock::new(HashMap::new()));
        let swarm_members = Arc::new(RwLock::new(HashMap::new()));
        let swarms_by_id = Arc::new(RwLock::new(HashMap::new()));
        let plan_proposals = Arc::new(RwLock::new(HashMap::new()));
        let swarm_plans = Arc::new(RwLock::new(HashMap::new()));
        let swarm_coordinators = Arc::new(RwLock::new(HashMap::new()));
        let file_touch = FileTouchService::new();
        let event_history = Arc::new(RwLock::new(std::collections::VecDeque::new()));
        let event_counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (swarm_event_tx, _) = broadcast::channel(8);
        let (global_event_tx, _) = broadcast::channel(8);
        let global_is_processing = Arc::new(RwLock::new(false));
        let shutdown_signals = Arc::new(RwLock::new(HashMap::new()));
        let soft_interrupt_queues: SessionInterruptQueues = Arc::new(RwLock::new(HashMap::new()));
        let mcp_pool = Arc::new(crate::mcp::SharedMcpPool::from_default_config());

        let connect = || {
            let (server_stream, client_stream) = crate::transport::Stream::pair().expect("socket pair");
            let task = tokio::spawn(handle_client(
                server_stream,
                Arc::clone(&sessions),
                global_event_tx.clone(),
                provider_template.clone(),
                global_is_processing.clone(),
                global_session_id.clone(),
                client_count.clone(),
                Arc::clone(&client_connections),
                swarm_members.clone(),
                swarms_by_id.clone(),
                plan_proposals.clone(),
                swarm_plans.clone(),
                swarm_coordinators.clone(),
                file_touch.clone(),
                event_history.clone(),
                event_counter.clone(),
                swarm_event_tx.clone(),
                "horon-agent-test".to_string(),
                "test".to_string(),
                mcp_pool.clone(),
                shutdown_signals.clone(),
                soft_interrupt_queues.clone(),
                AwaitMembersRuntime::default(),
                SwarmMutationRuntime::default(),
                Duration::ZERO,
            ));
            (task, client_stream)
        };

        let (task_a, stream_a) = connect();
        let (reader_a, mut writer_a) = stream_a.into_split();
        let mut reader_a = BufReader::new(reader_a);
        send_line(
            &mut writer_a,
            json!({
                "type": "subscribe",
                "id": 1,
                "working_dir": work,
                "supports_permission_requests": true,
            }),
        )
        .await;
        until_without_prompt(&mut reader_a, |event| matches!(event, ServerEvent::Done { id: 1 })).await;
        let session_id = sessions.read().await.keys().next().expect("subscribed session").clone();

        // Sibling non-ACP interactive client B attaches to the same session.
        let (task_b, stream_b) = connect();
        let (reader_b, mut writer_b) = stream_b.into_split();
        let mut reader_b = BufReader::new(reader_b);
        send_line(
            &mut writer_b,
            json!({
                "type": "subscribe",
                "id": 2,
                "target_session_id": session_id,
                "supports_permission_requests": true,
            }),
        )
        .await;
        until_without_prompt(&mut reader_b, |event| matches!(event, ServerEvent::Done { id: 2 })).await;

        // Turn 1: owner A stays connected while live sibling B approves immediately
        // and a duplicate decision from B is rejected as already decided.
        let live_marker = work.join("dual-live.marker");
        provider.push_tool_call(
            "call-dual-live",
            "bash",
            json!({"command": format!("touch '{}'", live_marker.display()), "intent": "qa"}),
        );
        send_line(
            &mut writer_a,
            json!({"type": "message", "id": 8, "content": "run live bash"}),
        )
        .await;
        let pending_live = until_without_prompt(&mut reader_b, |event| {
            matches!(event, ServerEvent::ApprovalPending { .. })
        })
        .await;
        let ServerEvent::ApprovalPending {
            request_id: live_req_id,
            ..
        } = pending_live
        else {
            unreachable!()
        };
        send_line(
            &mut writer_b,
            json!({"type": "permission_decision", "id": 9, "request_id": live_req_id, "decision": "allow"}),
        )
        .await;
        until_without_prompt(&mut reader_a, |event| matches!(event, ServerEvent::Done { id: 8 })).await;
        assert!(live_marker.exists(), "live sibling B's approval must execute the tool");
        send_line(
            &mut writer_b,
            json!({"type": "permission_decision", "id": 19, "request_id": live_req_id, "decision": "deny"}),
        )
        .await;
        let dup_reply = until_without_prompt(&mut reader_b, |event| {
            matches!(event, ServerEvent::Error { id: 19, .. })
        })
        .await;
        let ServerEvent::Error { message, .. } = dup_reply else {
            unreachable!()
        };
        assert!(message.contains("already decided"), "{message}");

        // Turn 2: turn owner A disconnects mid-approval; surviving sibling B approves.
        let marker = work.join("dual-failover.marker");
        provider.push_tool_call(
            "call-dual-failover",
            "bash",
            json!({"command": format!("touch '{}'", marker.display()), "intent": "qa"}),
        );
        send_line(
            &mut writer_a,
            json!({"type": "message", "id": 10, "content": "run bash"}),
        )
        .await;

        let pending_b = until_without_prompt(&mut reader_b, |event| {
            matches!(event, ServerEvent::ApprovalPending { .. })
        })
        .await;
        let ServerEvent::ApprovalPending { request_id, .. } = pending_b else {
            unreachable!()
        };
        assert!(!marker.exists());

        // Turn owner A disconnects mid-approval; surviving sibling B approves.
        drop(writer_a);
        drop(reader_a);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            crate::tool::ambient::shared_safety_system()
                .decision_for(&request_id)
                .is_none(),
            "disconnecting owner A must not deny approval while sibling B is attached"
        );

        send_line(
            &mut writer_b,
            json!({"type": "permission_decision", "id": 11, "request_id": request_id, "decision": "allow"}),
        )
        .await;
        until_without_prompt(&mut reader_b, |event| matches!(event, ServerEvent::Done { id: 10 })).await;
        assert!(marker.exists(), "sibling B's approval must execute the waiting tool");

        sessions.write().await.clear();
        drop(writer_b);
        drop(reader_b);
        for task in [task_a, task_b] {
            tokio::time::timeout(Duration::from_secs(10), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
    };
    run.await;

    match prev_home {
        Some(v) => crate::env::set_var("HORON_HOME", v),
        None => crate::env::remove_var("HORON_HOME"),
    }
    match prev_runtime {
        Some(v) => crate::env::set_var("HORON_AGENT_RUNTIME_DIR", v),
        None => crate::env::remove_var("HORON_AGENT_RUNTIME_DIR"),
    }
    crate::config::Config::invalidate_cache();
}

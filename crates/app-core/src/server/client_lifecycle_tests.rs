#![cfg_attr(test, allow(clippy::await_holding_lock))]
use super::*;
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use async_trait::async_trait;
use futures::stream;
use horon_agent_agent_runtime::SoftInterruptQueue;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct IsolatedReloadRecoveryEnv {
    prev_home: Option<std::ffi::OsString>,
    prev_runtime: Option<std::ffi::OsString>,
    _home: tempfile::TempDir,
    _runtime: tempfile::TempDir,
}

impl IsolatedReloadRecoveryEnv {
    fn new() -> Self {
        let home = tempfile::TempDir::new().expect("horon-agent home");
        let runtime = tempfile::TempDir::new().expect("runtime dir");
        let prev_home = std::env::var_os("HORON_HOME");
        let prev_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
        crate::env::set_var("HORON_HOME", home.path());
        crate::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime.path());
        crate::server::clear_reload_marker();
        Self {
            prev_home,
            prev_runtime,
            _home: home,
            _runtime: runtime,
        }
    }
}

impl Drop for IsolatedReloadRecoveryEnv {
    fn drop(&mut self) {
        crate::server::clear_reload_marker();
        if let Some(prev_home) = self.prev_home.take() {
            crate::env::set_var("HORON_HOME", prev_home);
        } else {
            crate::env::remove_var("HORON_HOME");
        }
        if let Some(prev_runtime) = self.prev_runtime.take() {
            crate::env::set_var("HORON_AGENT_RUNTIME_DIR", prev_runtime);
        } else {
            crate::env::remove_var("HORON_AGENT_RUNTIME_DIR");
        }
    }
}

/// Regression for issue #428: a turn actively streaming in this session but
/// NOT owned by the cancelling connection (no local task handle: post-reload
/// reattach, server-initiated wake turns, headless recovery) must abort
/// promptly even when the control handle's stop signal is a *different
/// instance* from the streaming agent's own `graceful_shutdown` signal.
///
/// Before the fix, `cancel_processing_message` hit the NO_LOCAL_TASK branch,
/// fired the stale handle-local signal (which nothing was listening to),
/// emitted `Interrupted` immediately, and the provider stream kept generating
/// for minutes ("Interrupting..." disappears, model keeps going, eventually
/// "Interrupted [x66]").
#[test]
fn cancel_aborts_detached_streaming_turn_with_stale_stop_signal() -> anyhow::Result<()> {
    let _lock = crate::storage::lock_test_env();
    let _env = IsolatedReloadRecoveryEnv::new();
    let session_id = "session_detached_streaming_cancel_428";

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async {
        let provider: Arc<dyn Provider> = Arc::new(NeverEndingStreamProvider);
        let registry = Registry::new(Arc::clone(&provider)).await;
        let mut session = crate::session::Session::create_with_id(session_id.to_string(), None, None);
        session.model = Some("never-ending-stream".to_string());
        let agent = Arc::new(Mutex::new(Agent::new_with_session(provider, registry, session, None)));

        let (event_tx, mut event_rx) = mpsc::unbounded_channel::<ServerEvent>();

        // Start the turn the way server-initiated paths do: no entry in any
        // connection's processing-task map.
        let turn_agent = Arc::clone(&agent);
        let turn = tokio::spawn(async move {
            process_message_streaming_mpsc(turn_agent, "stream forever", Vec::new(), None, event_tx).await
        });

        // Wait until the provider stream is actively producing output.
        loop {
            match tokio::time::timeout(Duration::from_secs(5), event_rx.recv()).await {
                Ok(Some(ServerEvent::TextDelta { .. })) => break,
                Ok(Some(_)) => continue,
                Ok(None) => panic!("event channel closed before streaming started"),
                Err(_) => panic!("turn never started streaming"),
            }
        }

        // Esc arrives on a connection that does not own the task. Its control
        // handle holds a stop signal instance that is NOT the streaming
        // agent's graceful_shutdown signal (stale/lost registration).
        let stale_stop_signal = InterruptSignal::new();
        let control =
            SessionControlHandle::cancel_only(session_id, SoftInterruptQueue::new(), stale_stop_signal.clone());
        let (client_event_tx, _client_event_rx) = mpsc::unbounded_channel::<ServerEvent>();
        let swarm_members = Arc::new(RwLock::new(HashMap::new()));
        let swarms_by_id = Arc::new(RwLock::new(HashMap::new()));
        let event_history = Arc::new(RwLock::new(std::collections::VecDeque::new()));
        let event_counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (swarm_event_tx, _) = broadcast::channel(8);
        let mut client_is_processing = false;
        let mut message_id = None;
        let mut cancel_session_id = None;
        let mut task = None;

        cancel_processing_message(
            &mut ProcessingState {
                client_is_processing: &mut client_is_processing,
                message_id: &mut message_id,
                session_id: &mut cancel_session_id,
                task: &mut task,
                turn_acquired: &Arc::new(AtomicBool::new(false)),
            },
            &control,
            &client_event_tx,
            &SwarmStatusRefs {
                members: &swarm_members,
                swarms_by_id: &swarms_by_id,
                event_history: &event_history,
                event_counter: &event_counter,
                event_tx: &swarm_event_tx,
            },
            Some(1),
            None,
            None,
        )
        .await;

        // The turn now keeps the agent until its idle state was forwarded; this
        // test plays the session fanout's part by reading that state off the raw
        // channel and reporting it forwarded.
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), event_rx.recv())
                .await
                .expect("the cancelled turn reports its idle state")
                .expect("the event channel stays open");
            if let ServerEvent::ForegroundState {
                running: false, run_id, ..
            } = event
            {
                crate::server::foreground_state::note_forwarded(&run_id);
                break;
            }
        }

        // The streaming turn must observe the cancel and stop promptly, not
        // minutes later when the provider happens to finish (issue #428).
        let result = tokio::time::timeout(Duration::from_secs(2), turn)
            .await
            .expect("streaming turn must abort promptly after cancel (issue #428)")
            .expect("turn task join");
        result.expect("cancelled turn should checkpoint cleanly");

        // The turn is over, so its cancel registration must be gone and the
        // agent's own signal must be reset so the *next* turn is not aborted
        // by the consumed cancel.
        assert!(
            crate::turn_cancel_registry::active_turn_signals(session_id).is_empty(),
            "finished turn must unregister its cancel signal"
        );
        let agent_signal = {
            let agent_guard = agent.lock().await;
            agent_guard.graceful_shutdown_signal()
        };
        assert!(
            !agent_signal.is_set(),
            "consumed cancel must not leak into the next turn"
        );
    });
    Ok(())
}

struct PanicOnForkProvider {
    forked: Arc<AtomicBool>,
}

/// Streams text deltas forever (one every 20ms) until dropped. Stands in for
/// a live provider stream that only stops when the turn observes a cancel.
struct NeverEndingStreamProvider;

#[async_trait]
impl Provider for NeverEndingStreamProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Ok(Box::pin(stream::unfold(0u64, |n| async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Some((Ok(StreamEvent::TextDelta(format!("token{} ", n))), n + 1))
        })))
    }

    fn name(&self) -> &str {
        "never-ending-stream"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }
}

#[derive(Clone, Default)]
struct FanoutStreamProvider;

#[async_trait]
impl Provider for FanoutStreamProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Ok(Box::pin(stream::unfold(0_u8, |step| async move {
            match step {
                0 => Some((Ok(StreamEvent::TextDelta("before attach".to_string())), 1)),
                1 => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    Some((Ok(StreamEvent::TextDelta("after attach".to_string())), 2))
                }
                2 => Some((
                    Ok(StreamEvent::MessageEnd {
                        stop_reason: Some("end_turn".to_string()),
                    }),
                    3,
                )),
                _ => None,
            }
        })))
    }

    fn name(&self) -> &str {
        "fanout-stream"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }
}

#[async_trait]
impl Provider for PanicOnForkProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        panic!("complete should never run in lightweight control test")
    }

    fn name(&self) -> &str {
        "panic-on-fork"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        self.forked.store(true, Ordering::SeqCst);
        panic!("fork should not run for lightweight control requests")
    }
}

#[tokio::test]
async fn client_initiated_turn_fans_out_stream_and_terminal_events_to_live_attachments() {
    let _guard = crate::storage::lock_test_env();
    // The turn persists its session through the event store, so the agent home
    // must be isolated too; a shared runtime dir alone leaves it in the ambient home.
    let _env = IsolatedReloadRecoveryEnv::new();
    let session_id = "session_live_attachment_fanout";

    let provider: Arc<dyn Provider> = Arc::new(FanoutStreamProvider);
    let registry = Registry::new(Arc::clone(&provider)).await;
    let mut session = crate::session::Session::create_with_id(session_id.to_string(), None, None);
    session.model = Some("fanout-stream".to_string());
    let agent = Arc::new(Mutex::new(Agent::new_with_session(provider, registry, session, None)));

    let (origin_tx, mut origin_rx) = mpsc::unbounded_channel::<ServerEvent>();
    let (attached_tx, mut attached_rx) = mpsc::unbounded_channel::<ServerEvent>();
    let swarm_members = Arc::new(RwLock::new(HashMap::from([(
        session_id.to_string(),
        SwarmMember {
            session_id: session_id.to_string(),
            event_tx: origin_tx.clone(),
            event_txs: HashMap::from([("origin".to_string(), origin_tx.clone())]),
            working_dir: None,
            swarm_id: None,
            swarm_enabled: false,
            status: "ready".to_string(),
            detail: None,
            task_label: None,
            friendly_name: None,
            report_back_to_session_id: None,
            latest_completion_report: None,
            role: "agent".to_string(),
            joined_at: Instant::now(),
            last_status_change: Instant::now(),
            is_headless: false,
            output_tail: None,
            todo_progress: None,
            todo_items: Vec::new(),
            runtime: crate::protocol::SwarmMemberRuntime::default(),
        },
    )])));
    let swarms_by_id = Arc::new(RwLock::new(HashMap::new()));
    let event_history = Arc::new(RwLock::new(std::collections::VecDeque::new()));
    let event_counter = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (swarm_event_tx, _) = broadcast::channel(8);
    let (processing_done_tx, mut processing_done_rx) = mpsc::unbounded_channel();
    let mut client_is_processing = false;
    let mut processing_message_id = None;
    let mut processing_session_id = None;
    let mut processing_task = None;
    start_processing_message(
        ProcessingMessage {
            id: 479,
            content: "stream to every attachment".to_string(),
            images: Vec::new(),
            system_reminder: None,
            active_skill: None,
            v2: None,
            expected_run_id: None,
        },
        session_id,
        None,
        &mut ProcessingState {
            client_is_processing: &mut client_is_processing,
            message_id: &mut processing_message_id,
            session_id: &mut processing_session_id,
            task: &mut processing_task,
            turn_acquired: &Arc::new(AtomicBool::new(false)),
        },
        &agent,
        &origin_tx,
        &processing_done_tx,
        Vec::new(),
        &SwarmStatusRefs {
            members: &swarm_members,
            swarms_by_id: &swarms_by_id,
            event_history: &event_history,
            event_counter: &event_counter,
            event_tx: &swarm_event_tx,
        },
    )
    .await;

    loop {
        let event = tokio::time::timeout(Duration::from_secs(2), origin_rx.recv())
            .await
            .expect("origin should receive the initial stream event promptly")
            .expect("origin event channel should remain open");
        if matches!(event, ServerEvent::TextDelta { ref text } if text == "before attach") {
            break;
        }
    }

    crate::server::register_session_event_sender(&swarm_members, session_id, "attached", attached_tx).await;

    for rx in [&mut origin_rx, &mut attached_rx] {
        let mut saw_post_attach_delta = false;
        let mut saw_message_end = false;
        let mut saw_done = false;
        while !saw_post_attach_delta || !saw_message_end || !saw_done {
            let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .expect("attachment should receive streamed event promptly")
                .expect("attachment event channel should remain open");
            saw_post_attach_delta |= matches!(
                event,
                ServerEvent::TextDelta { ref text } if text == "after attach"
            );
            if matches!(event, ServerEvent::MessageEnd { .. }) {
                assert!(!saw_done, "MessageEnd must precede the terminal Done event");
                saw_message_end = true;
            }
            saw_done |= matches!(event, ServerEvent::Done { id: 479 });
        }
    }

    let (done_id, result, _, _) = tokio::time::timeout(Duration::from_secs(2), processing_done_rx.recv())
        .await
        .expect("processing should complete promptly")
        .expect("processing completion channel should remain open");
    assert_eq!(done_id, 479);
    result.expect("turn should complete successfully");

    if let Some(handle) = processing_task.take() {
        handle.await.expect("processing task join");
    }
}

fn decode_request_or_event(line: &str) -> ServerEvent {
    serde_json::from_str(line.trim()).expect("decode server event")
}

#[derive(Clone, Default)]
struct SdkCallbackProvider {
    calls: Arc<std::sync::atomic::AtomicUsize>,
}
#[async_trait]
impl Provider for SdkCallbackProvider {
    async fn complete(&self, _: &[Message], tools: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "read");
        assert_eq!(tools[0].description, "SDK read callback");
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let events = if call.is_multiple_of(2) {
            vec![
                // The event store requires each tool-use id to be unique within a
                // session, so a repeated turn must not reuse one id.
                StreamEvent::ToolUseStart {
                    id: format!("model-call-{call}"),
                    name: "read".into(),
                },
                StreamEvent::ToolInputDelta("{}".into()),
                StreamEvent::ToolUseEnd,
                StreamEvent::MessageEnd {
                    stop_reason: Some("tool_use".into()),
                },
            ]
        } else {
            vec![
                StreamEvent::TextDelta("callback completed".into()),
                StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".into()),
                },
            ]
        };
        Ok(Box::pin(stream::iter(events.into_iter().map(Ok))))
    }
    fn name(&self) -> &str {
        "sdk-callback-test"
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

#[tokio::test]
async fn sdk_socket_configure_list_callback_and_busy_rejection() {
    sdk_socket_workflow(false).await;
}

async fn sdk_socket_workflow(response_only: bool) {
    let _lock = crate::storage::lock_test_env();
    let home = IsolatedReloadRecoveryEnv::new();
    let provider_template: Arc<dyn Provider> = Arc::new(SdkCallbackProvider::default());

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
    let (_global_event_tx, _) = broadcast::channel(8);
    let global_is_processing = Arc::new(RwLock::new(false));
    let shutdown_signals = Arc::new(RwLock::new(HashMap::new()));
    let soft_interrupt_queues: SessionInterruptQueues = Arc::new(RwLock::new(HashMap::new()));
    let mcp_pool = Arc::new(crate::mcp::SharedMcpPool::from_default_config());

    let connect = || {
        let (server_stream, client_stream) = crate::transport::Stream::pair().expect("socket pair");
        let server_task = tokio::spawn(handle_client(
            server_stream,
            Arc::clone(&sessions),
            _global_event_tx.clone(),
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
    let (server_task, client_stream) = connect();

    let (client_reader, mut client_writer) = client_stream.into_split();
    let mut client_reader = BufReader::new(client_reader);

    async fn send(writer: &mut crate::transport::WriteHalf, value: serde_json::Value) {
        writer.write_all(format!("{value}\n").as_bytes()).await.unwrap();
    }
    async fn until(
        reader: &mut BufReader<crate::transport::ReadHalf>,
        predicate: impl Fn(&ServerEvent) -> bool,
    ) -> ServerEvent {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).await.unwrap() > 0);
                let event: ServerEvent = serde_json::from_str(&line).unwrap();
                if predicate(&event) {
                    return event;
                }
            }
        })
        .await
        .expect("daemon event timeout")
    }
    use serde_json::json;
    send(
        &mut client_writer,
        json!({"type":"subscribe","id":1,"working_dir":home._home.path()}),
    )
    .await;
    until(&mut client_reader, |e| matches!(e, ServerEvent::Done { id: 1 })).await;
    if response_only {
        // Exercise actual Desktop/TUI Subscribe snapshots, including disabling
        // the tool again on a repeated subscription rather than retaining it.
        for (index, capability) in [false, true, false].into_iter().enumerate() {
            let id = 100 + index as u64 * 2;
            send(
                &mut client_writer,
                json!({
                    "type": "subscribe",
                    "id": id,
                    "working_dir": home._home.path(),
                    "supports_user_response": capability,
                }),
            )
            .await;
            until(
                &mut client_reader,
                |e| matches!(e, ServerEvent::Done { id: done } if *done == id),
            )
            .await;
            send(&mut client_writer, json!({"type":"list_tools","id":id + 1})).await;
            let ServerEvent::Tools { tools, .. } = until(
                &mut client_reader,
                |e| matches!(e, ServerEvent::Tools { id: listed, .. } if *listed == id + 1),
            )
            .await
            else {
                panic!("expected tool list")
            };
            assert_eq!(tools.iter().any(|t| t.name == "user_response"), capability);
        }
        // This test exercises catalog gating, not the 30-second retention of
        // idle unsaved sessions. Remove the isolated fixture before detaching.
        sessions.write().await.clear();
        drop(client_writer);
        drop(client_reader);
        tokio::time::timeout(Duration::from_secs(5), server_task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        return;
    }
    send(&mut client_writer, json!({"type":"configure_tools","id":2,"tools":{"enabled":[],"custom":[{"name":"read","description":"SDK read callback","parameters":{"type":"object"}}]}})).await;
    let configured = until(&mut client_reader, |e| {
        matches!(e, ServerEvent::Ack { id: 2 } | ServerEvent::Error { id: 2, .. })
    })
    .await;
    assert!(matches!(configured, ServerEvent::Ack { .. }), "{configured:?}");
    send(&mut client_writer, json!({"type":"list_tools","id":3})).await;
    let ServerEvent::Tools { tools, .. } = until(&mut client_reader, |e| {
        matches!(e, ServerEvent::Tools { id: 3, .. } | ServerEvent::Error { id: 3, .. })
    })
    .await
    else {
        panic!("expected tools")
    };
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "read");
    send(
        &mut client_writer,
        json!({"type":"message","id":4,"content":"call read"}),
    )
    .await;
    let ServerEvent::ToolCall { call_id, name, .. } =
        until(&mut client_reader, |e| matches!(e, ServerEvent::ToolCall { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(name, "read");
    send(&mut client_writer, json!({"type":"configure_tools","id":5,"tools":{}})).await;
    let busy = until(&mut client_reader, |e| {
        matches!(e, ServerEvent::Ack { id: 5 } | ServerEvent::Error { id: 5, .. })
    })
    .await;
    assert!(
        matches!(busy, ServerEvent::Error { .. }),
        "must not ack invalid/busy config: {busy:?}"
    );
    send(
        &mut client_writer,
        json!({"type":"tool_result","id":6,"call_id":call_id,"output":"SDK read output"}),
    )
    .await;
    let acknowledged = until(&mut client_reader, |e| {
        matches!(e, ServerEvent::Ack { id: 6 } | ServerEvent::Error { id: 6, .. })
    })
    .await;
    assert!(matches!(acknowledged, ServerEvent::Ack { .. }), "{acknowledged:?}");
    until(&mut client_reader, |e| matches!(e, ServerEvent::Done { id: 4 })).await;

    let session_a = sessions.read().await.keys().next().unwrap().clone();
    let (observer_task, observer_stream) = connect();
    let (observer_reader, mut observer_writer) = observer_stream.into_split();
    let mut observer_reader = BufReader::new(observer_reader);
    send(
        &mut observer_writer,
        json!({"type":"subscribe","id":20,"working_dir":home._home.path(),"target_session_id":session_a}),
    )
    .await;
    until(&mut observer_reader, |e| matches!(e, ServerEvent::Done { id: 20 })).await;

    // Explicit detach releases SDK ownership even while the socket stays open.
    send(&mut client_writer, json!({"type":"prepare_disconnect","id":21})).await;
    until(&mut client_reader, |e| matches!(e, ServerEvent::Done { id: 21 })).await;
    let tools = json!({"enabled":[],"custom":[{"name":"read","description":"SDK read callback","parameters":{"type":"object"}}]});
    send(
        &mut observer_writer,
        json!({"type":"configure_tools","id":22,"tools":tools}),
    )
    .await;
    let ack = until(&mut observer_reader, |e| {
        matches!(e, ServerEvent::Ack { id: 22 } | ServerEvent::Error { id: 22, .. })
    })
    .await;
    assert!(
        matches!(ack, ServerEvent::Ack { .. }),
        "detach must release owner: {ack:?}"
    );

    // Switching the owner to B must leave A unavailable, not route A's
    // callback to B. The first client keeps A's Agent alive throughout.
    let mut other_session = crate::session::Session::create_with_id("sdk_other_session".into(), None, None);
    other_session.working_dir = Some(home._home.path().to_string_lossy().into_owned());
    other_session.save().unwrap();
    let other_registry = Registry::new(provider_template.clone()).await;
    sessions.write().await.insert(
        "sdk_other_session".into(),
        Arc::new(Mutex::new(Agent::new_with_session(
            provider_template.clone(),
            other_registry,
            other_session,
            None,
        ))),
    );
    send(
        &mut observer_writer,
        json!({"type":"resume_session","id":23,"session_id":"sdk_other_session"}),
    )
    .await;
    until(&mut observer_reader, |e| matches!(e, ServerEvent::Done { id: 23 })).await;
    send(
        &mut client_writer,
        json!({"type":"message","id":24,"content":"call read after owner switch"}),
    )
    .await;
    until(&mut client_reader, |e| {
        assert!(
            !matches!(e, ServerEvent::ToolCall { .. }),
            "disconnected owner must not receive callback"
        );
        matches!(e, ServerEvent::Done { id: 24 })
    })
    .await;
    send(&mut observer_writer, json!({"type":"list_tools","id":25})).await;
    until(&mut observer_reader, |e| {
        assert!(
            !matches!(e, ServerEvent::ToolCall { .. }),
            "A callback must never reach B's owner connection"
        );
        matches!(e, ServerEvent::Tools { id: 25, .. })
    })
    .await;

    // A new owner can configure retained A after the prior owner switches.
    send(
        &mut client_writer,
        json!({"type":"configure_tools","id":26,"tools":tools}),
    )
    .await;
    let ack = until(&mut client_reader, |e| {
        matches!(e, ServerEvent::Ack { id: 26 } | ServerEvent::Error { id: 26, .. })
    })
    .await;
    assert!(
        matches!(ack, ServerEvent::Ack { .. }),
        "session switch must release owner: {ack:?}"
    );
    send(
        &mut client_writer,
        json!({"type":"message","id":7,"content":"call read again"}),
    )
    .await;
    let event = until(&mut client_reader, |e| matches!(e, ServerEvent::ToolCall { .. })).await;
    assert!(matches!(event, ServerEvent::ToolCall { session_id, .. } if session_id == session_a));
    drop(observer_writer);
    drop(observer_reader);
    // The observer resumed an unsaved, idle session that has nothing on disk.
    // Its disconnect therefore takes the documented reconnect-grace path
    // (`IDLE_RECONNECT_GRACE`): the live Agent is retained until a successor
    // attachment claims the session or the grace expires. Nothing reconnects
    // here, so the deadline must cover that whole window, not just the
    // disconnect work that follows it.
    tokio::time::timeout(Duration::from_secs(40), observer_task)
        .await
        .expect("observer lifecycle should finish within the reconnect grace")
        .unwrap()
        .unwrap();
    // Disconnect with a pending callback must not wait for the 120s tool-callback
    // deadline; it may only wait for the idle-reconnect grace described above.
    drop(client_writer);
    drop(client_reader);
    tokio::time::timeout(Duration::from_secs(40), server_task)
        .await
        .expect("client lifecycle should finish within the reconnect grace")
        .unwrap()
        .unwrap();
}

#[derive(Clone)]
struct AcpBridgeTurnProvider {
    open: Arc<tokio::sync::watch::Sender<bool>>,
}

impl AcpBridgeTurnProvider {
    fn new() -> Self {
        Self {
            open: Arc::new(tokio::sync::watch::channel(false).0),
        }
    }

    fn hold_turn(&self) -> Arc<tokio::sync::watch::Sender<bool>> {
        Arc::clone(&self.open)
    }
}

#[async_trait]
impl Provider for AcpBridgeTurnProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        use futures::StreamExt as _;
        let mut open = self.open.subscribe();
        Ok(Box::pin(
            stream::once(async move { Ok(StreamEvent::TextDelta("turn started".to_string())) }).chain(stream::once(
                async move {
                    loop {
                        if *open.borrow_and_update() {
                            break;
                        }
                        if open.changed().await.is_err() {
                            break;
                        }
                    }
                    Ok(StreamEvent::MessageEnd {
                        stop_reason: Some("end_turn".to_string()),
                    })
                },
            )),
        ))
    }

    fn name(&self) -> &str {
        "acp-bridge-turn"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

/// An ACP subscription must carry its editor a client request while its own turn
/// runs, resolve the daemon-side call with the answer, refuse answers from other
/// connections, and stop routing the moment the turn ends.
#[tokio::test]
async fn acp_session_bridge_round_trip_and_desktop_turn_uses_local_fs() {
    let _lock = crate::storage::lock_test_env();
    let home = IsolatedReloadRecoveryEnv::new();
    let provider = AcpBridgeTurnProvider::new();
    let turn_gate = provider.hold_turn();
    let provider_template: Arc<dyn Provider> = Arc::new(provider);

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
    let (_global_event_tx, _) = broadcast::channel(8);
    let global_is_processing = Arc::new(RwLock::new(false));
    let shutdown_signals = Arc::new(RwLock::new(HashMap::new()));
    let soft_interrupt_queues: SessionInterruptQueues = Arc::new(RwLock::new(HashMap::new()));
    let mcp_pool = Arc::new(crate::mcp::SharedMcpPool::from_default_config());

    let connect = || {
        let (server_stream, client_stream) = crate::transport::Stream::pair().expect("socket pair");
        let server_task = tokio::spawn(handle_client(
            server_stream,
            Arc::clone(&sessions),
            _global_event_tx.clone(),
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

    async fn send(writer: &mut crate::transport::WriteHalf, value: serde_json::Value) {
        writer.write_all(format!("{value}\n").as_bytes()).await.unwrap();
    }
    async fn until(
        reader: &mut BufReader<crate::transport::ReadHalf>,
        predicate: impl Fn(&ServerEvent) -> bool,
    ) -> ServerEvent {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).await.unwrap() > 0);
                let event: ServerEvent = serde_json::from_str(&line).unwrap();
                if predicate(&event) {
                    return event;
                }
            }
        })
        .await
        .expect("daemon event timeout")
    }
    use serde_json::json;

    let (server_task, client_stream) = connect();
    let (client_reader, mut client_writer) = client_stream.into_split();
    let mut client_reader = BufReader::new(client_reader);

    send(
        &mut client_writer,
        json!({
            "type": "subscribe",
            "id": 1,
            "working_dir": home._home.path(),
            "acp": {"client_capabilities": {"fs_read_text_file": true}},
        }),
    )
    .await;
    until(&mut client_reader, |event| matches!(event, ServerEvent::Done { id: 1 })).await;

    let session_id = sessions
        .read()
        .await
        .keys()
        .next()
        .expect("a subscribed session")
        .clone();
    assert!(crate::tool::acp_session::is_acp(&session_id));
    assert!(
        crate::tool::client_bridge::for_session(&session_id).is_none(),
        "no turn is running, so nothing routes to the editor yet"
    );

    let (observer_task, observer_stream) = connect();
    let (observer_reader, mut observer_writer) = observer_stream.into_split();
    let mut observer_reader = BufReader::new(observer_reader);
    send(
        &mut observer_writer,
        json!({
            "type": "subscribe",
            "id": 20,
            "working_dir": home._home.path(),
            "target_session_id": session_id,
        }),
    )
    .await;
    until(&mut observer_reader, |event| {
        matches!(event, ServerEvent::Done { id: 20 })
    })
    .await;

    send(&mut client_writer, json!({"type":"message","id":2,"content":"start"})).await;
    until(
        &mut client_reader,
        |event| matches!(event, ServerEvent::TextDelta { text } if text == "turn started"),
    )
    .await;
    let bridge = crate::tool::client_bridge::for_session(&session_id)
        .expect("the ACP connection's running turn routes fs calls to the editor");

    let caller = {
        let bridge = Arc::clone(&bridge);
        tokio::spawn(async move {
            bridge
                .call(
                    "fs/read_text_file",
                    json!({"path": "/tmp/unsaved-buffer.txt"}),
                    Some("tool-call-1".to_string()),
                    Duration::from_secs(10),
                )
                .await
        })
    };
    let (request_id, method, params, tool_call_id) = match until(&mut client_reader, |event| {
        matches!(event, ServerEvent::ClientRequest { .. })
    })
    .await
    {
        ServerEvent::ClientRequest {
            request_id,
            method,
            params,
            tool_call_id,
        } => (request_id, method, params, tool_call_id),
        other => panic!("expected a client request, got {other:?}"),
    };
    assert_eq!(method, "fs/read_text_file");
    assert_eq!(params["path"], "/tmp/unsaved-buffer.txt");
    assert_eq!(tool_call_id.as_deref(), Some("tool-call-1"));

    send(
        &mut observer_writer,
        json!({
            "type": "client_response",
            "id": 21,
            "request_id": request_id,
            "result": {"content": "answered by the wrong connection"},
        }),
    )
    .await;
    let rejected = until(&mut observer_reader, |event| {
        matches!(event, ServerEvent::Ack { id: 21 } | ServerEvent::Error { id: 21, .. })
    })
    .await;
    match rejected {
        ServerEvent::Error { message, .. } => assert!(
            message.contains("not served by this connection"),
            "another connection must be told why it cannot answer: {message}"
        ),
        other => panic!("a response from another connection must be rejected, got {other:?}"),
    }

    send(
        &mut client_writer,
        json!({
            "type": "client_response",
            "id": 3,
            "request_id": request_id,
            "result": {"content": "unsaved buffer"},
        }),
    )
    .await;
    let ack = until(&mut client_reader, |event| {
        matches!(event, ServerEvent::Ack { id: 3 } | ServerEvent::Error { id: 3, .. })
    })
    .await;
    assert!(matches!(ack, ServerEvent::Ack { .. }), "{ack:?}");
    let answer = caller
        .await
        .expect("the call task must not panic")
        .expect("the call resolves");
    assert_eq!(answer["content"], "unsaved buffer");

    send(
        &mut client_writer,
        json!({
            "type": "client_response",
            "id": 4,
            "request_id": request_id,
            "result": {"content": "answered twice"},
        }),
    )
    .await;
    let repeated = until(&mut client_reader, |event| {
        matches!(event, ServerEvent::Ack { id: 4 } | ServerEvent::Error { id: 4, .. })
    })
    .await;
    match repeated {
        ServerEvent::Error { message, .. } => assert_eq!(message, "unknown client request"),
        other => panic!("a second answer to the same request must be an error, got {other:?}"),
    }

    turn_gate.send(true).expect("the turn gate stays open");
    until(&mut client_reader, |event| matches!(event, ServerEvent::Done { id: 2 })).await;
    assert!(
        crate::tool::client_bridge::for_session(&session_id).is_none(),
        "a finished ACP turn must leave no owner, so a later daemon turn uses local fs"
    );

    drop(bridge);
    sessions.write().await.clear();
    drop((client_writer, client_reader, observer_writer, observer_reader));
    for task in [server_task, observer_task] {
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

#[path = "client_lifecycle_tests/acp_background_work.rs"]
mod acp_background_work;
#[path = "client_lifecycle_tests/acp_permission.rs"]
mod acp_permission;
#[path = "client_lifecycle_tests/acp_tool_cancel.rs"]
mod acp_tool_cancel;
#[path = "client_lifecycle_tests/acp_v2_events.rs"]
mod acp_v2_events;
#[path = "client_lifecycle_tests/lightweight_comm.rs"]
mod lightweight_comm;
#[path = "client_lifecycle_tests/rewind.rs"]
mod rewind;
#[path = "client_lifecycle_tests/session_delete.rs"]
mod session_delete;
#[path = "client_lifecycle_tests/system_prompt.rs"]
mod system_prompt;

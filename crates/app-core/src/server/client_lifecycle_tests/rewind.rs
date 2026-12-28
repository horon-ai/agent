use super::*;
use serde_json::json;
use tokio::sync::Notify;

/// Provider whose completion blocks on a gate so the test can prove
/// `Request::Rewind { summarize: true }` never holds the agent lock or stalls
/// concurrent pings and peer clients while waiting on summary generation.
#[derive(Clone)]
struct GatedSummaryProvider {
    started: Arc<Notify>,
    release: Arc<Notify>,
    summary: String,
}

#[async_trait]
impl Provider for GatedSummaryProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        self.started.notify_one();
        self.release.notified().await;
        let text = self.summary.clone();
        Ok(Box::pin(stream::iter(vec![
            Ok(StreamEvent::TextDelta(text)),
            Ok(StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".to_string()),
            }),
        ])))
    }

    fn name(&self) -> &str {
        "gated-summary"
    }

    fn model(&self) -> String {
        "gated-summary-model".to_string()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

async fn send_json(writer: &mut crate::transport::WriteHalf, value: serde_json::Value) {
    writer.write_all(format!("{value}\n").as_bytes()).await.unwrap();
}

async fn until(
    reader: &mut BufReader<crate::transport::ReadHalf>,
    predicate: impl Fn(&ServerEvent) -> bool,
) -> ServerEvent {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).await.unwrap() > 0, "stream closed");
            let event: ServerEvent = serde_json::from_str(&line).unwrap();
            if predicate(&event) {
                return event;
            }
        }
    })
    .await
    .expect("timed out waiting for server event")
}

fn persisted_texts(session_id: &str) -> Vec<String> {
    crate::session::Session::load(session_id)
        .unwrap()
        .history_messages()
        .unwrap()
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            crate::message::ContentBlock::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
#[expect(
    clippy::await_holding_lock,
    reason = "HORON_HOME is process-global; tests serialize env access under lock_test_env"
)]
async fn rewind_with_summary_does_not_stall_ping_or_peer_and_undo_restores_branch() {
    let _lock = crate::storage::lock_test_env();
    let home = IsolatedReloadRecoveryEnv::new();
    std::fs::write(
        home._home.path().join("config.toml"),
        "[compaction]\nrewind_summary = true\n",
    )
    .expect("write config.toml");
    crate::config::invalidate_config_cache();

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let summary_text = "## What was tried\nTested parser.\n\n## Facts learned\nLexer quotes broke.";
    let provider: Arc<dyn Provider> = Arc::new(GatedSummaryProvider {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        summary: summary_text.to_string(),
    });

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
            Arc::clone(&provider),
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
        (task, client_stream)
    };

    let (task_a, stream_a) = connect();
    let (reader_a, mut writer_a) = stream_a.into_split();
    let mut reader_a = BufReader::new(reader_a);
    send_json(
        &mut writer_a,
        json!({"type": "subscribe", "id": 1, "working_dir": home._home.path()}),
    )
    .await;
    until(&mut reader_a, |event| matches!(event, ServerEvent::Done { id: 1 })).await;
    let session_id = sessions.read().await.keys().next().expect("subscribed session").clone();

    // Seed 4 visible messages on the session.
    let agent_arc = Arc::clone(sessions.read().await.get(&session_id).expect("agent"));
    {
        let mut guard = agent_arc.lock().await;
        guard.add_message(
            crate::message::Role::User,
            vec![crate::message::ContentBlock::Text {
                text: "msg-1".into(),
                cache_control: None,
            }],
        );
        guard.add_message(
            crate::message::Role::Assistant,
            vec![crate::message::ContentBlock::Text {
                text: "msg-2".into(),
                cache_control: None,
            }],
        );
        guard.add_message(
            crate::message::Role::User,
            vec![crate::message::ContentBlock::Text {
                text: "msg-3".into(),
                cache_control: None,
            }],
        );
        guard.add_message(
            crate::message::Role::Assistant,
            vec![crate::message::ContentBlock::Text {
                text: "msg-4".into(),
                cache_control: None,
            }],
        );
        guard.save_session().unwrap();
    }
    let initial_persisted = persisted_texts(&session_id);

    // Attach a sibling client B to verify live peer resync on Rewind + RewindUndo.
    let (task_b, stream_b) = connect();
    let (reader_b, mut writer_b) = stream_b.into_split();
    let mut reader_b = BufReader::new(reader_b);
    send_json(
        &mut writer_b,
        json!({"type": "subscribe", "id": 2, "target_session_id": session_id}),
    )
    .await;
    until(&mut reader_b, |event| matches!(event, ServerEvent::Done { id: 2 })).await;

    // Start `Rewind { summarize: true }` and wait until summary completion enters the provider.
    send_json(
        &mut writer_a,
        json!({"type": "rewind", "id": 10, "message_index": 2, "summarize": true}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("rewind summary must reach the provider");

    // While summary generation is blocked in flight:
    // 1. Agent mutex is NOT held (other clients / operations are not stalled).
    assert!(
        agent_arc.try_lock().is_ok(),
        "agent.lock() must not be held across rewind summary network completion"
    );
    // 2. Peer client B already received the unsolicited live History snapshot (id=0) with 2 messages.
    let peer_rewind = until(
        &mut reader_b,
        |event| matches!(event, ServerEvent::History(h) if h.id == 0),
    )
    .await;
    let ServerEvent::History(peer_history) = peer_rewind else {
        unreachable!()
    };
    assert_eq!(peer_history.messages.len(), 2);

    // 3. Same connection A remains responsive to Ping while summary is in flight.
    send_json(&mut writer_a, json!({"type": "ping", "id": 11})).await;
    until(&mut reader_a, |event| matches!(event, ServerEvent::Pong { id: 11, .. })).await;

    // Release summary completion and verify Rewind reply arrives with 2 visible messages
    // plus the hidden branch summary stored in history.
    release.notify_one();
    let rewind_reply = until(
        &mut reader_a,
        |event| matches!(event, ServerEvent::History(h) if h.id == 10),
    )
    .await;
    let ServerEvent::History(rewind_history) = rewind_reply else {
        unreachable!()
    };
    assert_eq!(rewind_history.messages.len(), 2);
    let stored = persisted_texts(&session_id);
    assert!(
        stored.iter().any(|text| text.contains("Lexer quotes broke.")),
        "branch summary must be stored in the kept branch: {stored:?}"
    );

    // RewindUndo restores all 4 messages, drops the summary, and pushes live History to peer B.
    send_json(&mut writer_a, json!({"type": "rewind_undo", "id": 12})).await;
    let undo_reply = until(
        &mut reader_a,
        |event| matches!(event, ServerEvent::History(h) if h.id == 12),
    )
    .await;
    let ServerEvent::History(undo_history) = undo_reply else {
        unreachable!()
    };
    assert_eq!(undo_history.messages.len(), 4);
    let peer_undo = until(
        &mut reader_b,
        |event| matches!(event, ServerEvent::History(h) if h.id == 0),
    )
    .await;
    let ServerEvent::History(peer_undo_history) = peer_undo else {
        unreachable!()
    };
    assert_eq!(peer_undo_history.messages.len(), 4);
    let after_undo = persisted_texts(&session_id);
    assert_eq!(after_undo, initial_persisted);
    assert!(
        !after_undo.iter().any(|text| text.contains("Lexer quotes broke.")),
        "undo must drop the rewind branch summary: {after_undo:?}"
    );

    sessions.write().await.clear();
    drop((writer_a, reader_a, writer_b, reader_b));
    for task in [task_a, task_b] {
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

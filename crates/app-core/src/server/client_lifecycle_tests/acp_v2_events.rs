//! Daemon reports for ACP v2 connections: insertions, foreground state, tool exits, message ids.

use super::*;
use serde_json::{Value, json};
use std::collections::VecDeque;
use tokio::sync::Semaphore;

const DEADLINE: Duration = Duration::from_secs(30);

pub(super) struct Step {
    gate: Option<Arc<Semaphore>>,
    events: Vec<StreamEvent>,
}

/// Answers each provider call with the next scripted step, then plain text.
#[derive(Clone, Default)]
pub(super) struct V2Provider {
    script: Arc<std::sync::Mutex<VecDeque<Step>>>,
}

fn text_events(text: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::TextDelta(text.to_string()),
        StreamEvent::MessageEnd {
            stop_reason: Some("end_turn".into()),
        },
    ]
}

impl V2Provider {
    pub(super) fn push(&self, step: Step) {
        self.script
            .lock()
            .expect("the script is never poisoned")
            .push_back(step);
    }

    pub(super) fn push_tool_call(&self, id: &str, name: &str, input: Value) {
        self.push(Step {
            gate: None,
            events: vec![
                StreamEvent::ToolUseStart {
                    id: id.to_string(),
                    name: name.to_string(),
                },
                StreamEvent::ToolInputDelta(input.to_string()),
                StreamEvent::ToolUseEnd,
                StreamEvent::MessageEnd {
                    stop_reason: Some("tool_use".into()),
                },
            ],
        });
        self.push(Step {
            gate: None,
            events: text_events("tool round finished"),
        });
    }
}

#[async_trait]
impl Provider for V2Provider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        let step = self.script.lock().expect("the script is never poisoned").pop_front();
        let events = match step {
            Some(Step { gate, events }) => {
                if let Some(gate) = gate {
                    let _permit = gate.acquire().await.expect("the gate stays open");
                }
                events
            }
            None => text_events("finished"),
        };
        Ok(Box::pin(stream::iter(events.into_iter().map(Ok))))
    }

    fn name(&self) -> &str {
        "acp-v2-events-test"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

pub(super) struct Conn {
    task: tokio::task::JoinHandle<Result<()>>,
    reader: BufReader<crate::transport::ReadHalf>,
    writer: crate::transport::WriteHalf,
}

impl Conn {
    pub(super) async fn send(&mut self, value: Value) {
        let mut line = value.to_string();
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .await
            .expect("the daemon reads the frame");
    }

    async fn next_raw(&mut self) -> (String, ServerEvent) {
        let mut line = String::new();
        let read = tokio::time::timeout(DEADLINE, self.reader.read_line(&mut line))
            .await
            .expect("the daemon answers within the deadline")
            .expect("the connection stays readable");
        assert!(read > 0, "the connection closed before the expected event");
        let event = serde_json::from_str(line.trim()).expect("the daemon frames a server event");
        (line, event)
    }

    pub(super) async fn until(&mut self, stop: impl Fn(&ServerEvent) -> bool) -> Vec<ServerEvent> {
        self.until_raw(stop).await.into_iter().map(|(_, event)| event).collect()
    }

    async fn until_raw(&mut self, stop: impl Fn(&ServerEvent) -> bool) -> Vec<(String, ServerEvent)> {
        let mut seen = Vec::new();
        loop {
            let (line, event) = self.next_raw().await;
            let done = stop(&event);
            seen.push((line, event));
            if done {
                return seen;
            }
        }
    }
}

pub(super) struct Harness {
    _env: IsolatedReloadRecoveryEnv,
    work: tempfile::TempDir,
    pub(super) provider: V2Provider,
    sessions: SessionAgents,
    global_session_id: Arc<RwLock<String>>,
    client_count: Arc<RwLock<usize>>,
    client_connections: Arc<RwLock<HashMap<String, ClientConnectionInfo>>>,
    swarm_members: Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: Arc<RwLock<HashMap<String, HashSet<String>>>>,
    plan_proposals: PlanProposalStore,
    swarm_plans: Arc<RwLock<HashMap<String, VersionedPlan>>>,
    swarm_coordinators: Arc<RwLock<HashMap<String, String>>>,
    file_touch: FileTouchService,
    event_history: Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: Arc<std::sync::atomic::AtomicU64>,
    swarm_event_tx: broadcast::Sender<SwarmEvent>,
    global_event_tx: broadcast::Sender<ServerEvent>,
    global_is_processing: Arc<RwLock<bool>>,
    shutdown_signals: Arc<RwLock<HashMap<String, InterruptSignal>>>,
    soft_interrupt_queues: SessionInterruptQueues,
    mcp_pool: Arc<crate::mcp::SharedMcpPool>,
    // Last, so the environment above is restored before another test may run.
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Harness {
    pub(super) fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let env = IsolatedReloadRecoveryEnv::new();
        crate::config::invalidate_config_cache();
        Self {
            _lock: lock,
            _env: env,
            work: tempfile::TempDir::new().expect("work dir"),
            provider: V2Provider::default(),
            sessions: Arc::new(RwLock::new(HashMap::new())),
            global_session_id: Arc::new(RwLock::new(String::new())),
            client_count: Arc::new(RwLock::new(0usize)),
            client_connections: Arc::new(RwLock::new(HashMap::new())),
            swarm_members: Arc::new(RwLock::new(HashMap::new())),
            swarms_by_id: Arc::new(RwLock::new(HashMap::new())),
            plan_proposals: Arc::new(RwLock::new(HashMap::new())),
            swarm_plans: Arc::new(RwLock::new(HashMap::new())),
            swarm_coordinators: Arc::new(RwLock::new(HashMap::new())),
            file_touch: FileTouchService::new(),
            event_history: Arc::new(RwLock::new(std::collections::VecDeque::new())),
            event_counter: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            swarm_event_tx: broadcast::channel(8).0,
            global_event_tx: broadcast::channel(8).0,
            global_is_processing: Arc::new(RwLock::new(false)),
            shutdown_signals: Arc::new(RwLock::new(HashMap::new())),
            soft_interrupt_queues: Arc::new(RwLock::new(HashMap::new())),
            mcp_pool: Arc::new(crate::mcp::SharedMcpPool::from_default_config()),
        }
    }

    fn connect(&self) -> Conn {
        let provider_template: Arc<dyn Provider> = Arc::new(self.provider.clone());
        let (server_stream, client_stream) = crate::transport::Stream::pair().expect("socket pair");
        let task = tokio::spawn(handle_client(
            server_stream,
            Arc::clone(&self.sessions),
            self.global_event_tx.clone(),
            provider_template,
            self.global_is_processing.clone(),
            self.global_session_id.clone(),
            self.client_count.clone(),
            Arc::clone(&self.client_connections),
            self.swarm_members.clone(),
            self.swarms_by_id.clone(),
            self.plan_proposals.clone(),
            self.swarm_plans.clone(),
            self.swarm_coordinators.clone(),
            self.file_touch.clone(),
            self.event_history.clone(),
            self.event_counter.clone(),
            self.swarm_event_tx.clone(),
            "horon-agent-test".to_string(),
            "🧪".to_string(),
            self.mcp_pool.clone(),
            self.shutdown_signals.clone(),
            self.soft_interrupt_queues.clone(),
            AwaitMembersRuntime::default(),
            SwarmMutationRuntime::default(),
            std::time::Duration::ZERO,
        ));
        let (reader, writer) = client_stream.into_split();
        Conn {
            task,
            reader: BufReader::new(reader),
            writer,
        }
    }

    fn work_dir(&self) -> String {
        self.work.path().display().to_string()
    }

    /// A v2 editor connection, attached once its foreground snapshot arrived.
    pub(super) async fn connect_v2(&self, target: Option<&str>, permission_requests: bool) -> Conn {
        let mut conn = self.connect();
        let mut subscribe = json!({
            "type": "subscribe",
            "id": 1,
            "working_dir": self.work_dir(),
            "acp": {
                "client_capabilities": {},
                "permission_requests": permission_requests,
                "protocol_version": 2,
            },
        });
        if let Some(target) = target {
            subscribe["target_session_id"] = json!(target);
        }
        conn.send(subscribe).await;
        conn.until(|event| matches!(event, ServerEvent::ForegroundState { snapshot: true, .. }))
            .await;
        conn
    }

    /// A v1 editor (`acp` without a version) or, with `acp: false`, a plain
    /// client such as the desktop.
    pub(super) async fn connect_other(&self, target: Option<&str>, acp: bool) -> (Conn, Vec<String>) {
        let mut conn = self.connect();
        let mut subscribe = json!({"type": "subscribe", "id": 1, "working_dir": self.work_dir()});
        if acp {
            subscribe["acp"] = json!({"client_capabilities": {}, "permission_requests": false});
        }
        if let Some(target) = target {
            subscribe["target_session_id"] = json!(target);
        }
        conn.send(subscribe).await;
        let lines = conn
            .until_raw(|event| matches!(event, ServerEvent::Done { id: 1 }))
            .await
            .into_iter()
            .map(|(line, _)| line)
            .collect();
        (conn, lines)
    }

    pub(super) async fn only_session(&self) -> String {
        let sessions = self.sessions.read().await;
        assert_eq!(sessions.len(), 1, "exactly one session exists");
        sessions.keys().next().expect("a subscribed session").clone()
    }

    pub(super) async fn close(self, conns: Vec<Conn>) {
        self.sessions.write().await.clear();
        for conn in conns {
            let Conn { task, reader, writer } = conn;
            drop(writer);
            drop(reader);
            tokio::time::timeout(Duration::from_secs(10), task)
                .await
                .expect("the connection ends")
                .expect("the connection task does not panic")
                .expect("the connection ends cleanly");
        }
    }
}

pub(super) fn is_idle(event: &ServerEvent) -> bool {
    matches!(
        event,
        ServerEvent::ForegroundState {
            running: false,
            snapshot: false,
            ..
        }
    )
}

pub(super) fn is_running(event: &ServerEvent) -> bool {
    matches!(
        event,
        ServerEvent::ForegroundState {
            running: true,
            snapshot: false,
            ..
        }
    )
}

pub(super) fn position(events: &[ServerEvent], what: &str, matches: impl Fn(&ServerEvent) -> bool) -> usize {
    events
        .iter()
        .position(matches)
        .unwrap_or_else(|| panic!("{what} is missing from {events:#?}"))
}

fn inserted_id(events: &[ServerEvent], request_id: u64) -> String {
    events
        .iter()
        .find_map(|event| match event {
            ServerEvent::UserMessageInserted { id, message_id } if *id == request_id => Some(message_id.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no insertion for request {request_id} in {events:#?}"))
}

/// (start_message_id, user_content, run_id) of the turn's running state.
pub(super) fn running_state(events: &[ServerEvent]) -> (Option<String>, Option<String>, String) {
    events
        .iter()
        .find_map(|event| match event {
            ServerEvent::ForegroundState {
                running: true,
                snapshot: false,
                start_message_id,
                user_content,
                run_id,
                ..
            } => Some((start_message_id.clone(), user_content.clone(), run_id.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no running state in {events:#?}"))
}

fn stop_reason(event: &ServerEvent) -> Option<String> {
    match event {
        ServerEvent::ForegroundState { stop_reason, .. } => stop_reason.clone(),
        other => panic!("not a foreground state: {other:?}"),
    }
}

/// A request whose reply travels this connection's event queue, so every
/// event queued for the connection before it has been written once it arrives.
async fn barrier(conn: &mut Conn, id: u64) -> Vec<(String, ServerEvent)> {
    conn.send(json!({"type": "withdraw_message", "id": id, "message_request_id": 9_999_999}))
        .await;
    conn.until_raw(|event| matches!(event, ServerEvent::Error { id: reply, .. } if *reply == id))
        .await
}

async fn history(conn: &mut Conn, id: u64) -> (String, Vec<crate::protocol::HistoryMessage>) {
    conn.send(json!({"type": "get_history", "id": id})).await;
    let lines = conn
        .until_raw(|event| matches!(event, ServerEvent::History { id: reply, .. } if *reply == id))
        .await;
    let (line, event) = lines.into_iter().last().expect("the history reply");
    let ServerEvent::History { messages, .. } = event else {
        unreachable!()
    };
    (line, messages)
}

#[tokio::test]
async fn v2_subscriber_gets_insert_before_first_delta() {
    let h = Harness::new();
    let mut editor = h.connect_v2(None, false).await;
    editor
        .send(json!({"type": "message", "id": 10, "content": "hello"}))
        .await;
    let events = editor.until(is_idle).await;

    let inserted = position(&events, "the insertion", |event| {
        matches!(event, ServerEvent::UserMessageInserted { id: 10, .. })
    });
    let running = position(&events, "the running state", is_running);
    let first_delta = position(&events, "the first delta", |event| {
        matches!(event, ServerEvent::TextDelta { .. })
    });
    assert!(inserted < running, "insertion precedes the turn state: {events:#?}");
    assert!(
        running < first_delta,
        "the turn state precedes the first delta: {events:#?}"
    );
    let (start_id, user_content, run_id) = running_state(&events);
    assert_eq!(start_id.as_deref(), Some(inserted_id(&events, 10).as_str()));
    assert_eq!(user_content.as_deref(), Some("hello"));
    assert!(!run_id.is_empty(), "a running turn names its run");
    assert_eq!(
        stop_reason(events.last().expect("the idle state")).as_deref(),
        Some("end_turn")
    );
    h.close(vec![editor]).await;
}

#[tokio::test]
async fn v1_and_plain_subscribers_get_no_v2_events_and_no_message_id() {
    let h = Harness::new();
    let (mut v1, mut v1_lines) = h.connect_other(None, true).await;
    let session_id = h.only_session().await;
    let (mut desktop, mut desktop_lines) = h.connect_other(Some(&session_id), false).await;
    // Attaching last makes the v2 editor the session's ACP owner, so the shell
    // exit below is produced at all.
    let mut editor = h.connect_v2(Some(&session_id), false).await;

    h.provider
        .push_tool_call("call-exit", "bash", json!({"command": "exit 3", "intent": "qa"}));
    editor
        .send(json!({"type": "message", "id": 10, "content": "run it"}))
        .await;
    let editor_events = editor.until(is_idle).await;
    assert!(editor_events.iter().any(is_running), "{editor_events:#?}");
    assert!(
        editor_events
            .iter()
            .any(|event| matches!(event, ServerEvent::ToolExit { .. })),
        "the v2 editor gets the exit: {editor_events:#?}"
    );
    let (editor_history, _) = history(&mut editor, 20).await;
    assert!(editor_history.contains("\"message_id\""), "{editor_history}");

    for (conn, lines) in [(&mut v1, &mut v1_lines), (&mut desktop, &mut desktop_lines)] {
        lines.extend(barrier(conn, 30).await.into_iter().map(|(line, _)| line));
        let (history_line, _) = history(conn, 31).await;
        lines.push(history_line);
        let stream = lines.concat();
        assert!(
            stream.contains("\"type\":\"done\""),
            "the turn reached this client: {stream}"
        );
        for forbidden in [
            "\"user_message_inserted\"",
            "\"foreground_state\"",
            "\"tool_exit\"",
            "\"message_id\"",
            "\"turn_start\"",
        ] {
            assert!(!stream.contains(forbidden), "{forbidden} leaked: {stream}");
        }
    }
    h.close(vec![editor, v1, desktop]).await;
}

#[path = "turn_end_race.rs"]
mod turn_end_race;

#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::{
    Server, SessionInterruptQueues, SwarmMember, dispatch_background_task_completion, dispatch_monitor_wake,
    dispatch_swarm_await_completion, persist_swarm_state_snapshot,
};
use crate::agent::Agent;
use crate::bus::{BackgroundTaskCompleted, BackgroundTaskStatus, Bus, BusEvent, SwarmAwaitCompleted};
use crate::message::{Message, Role, StreamEvent, ToolDefinition};
use crate::protocol::{NotificationType, ServerEvent};
use crate::provider::{EventStream, Provider};
use crate::server::reload_recovery::ReloadContext;
use crate::tool::Registry;
use anyhow::Result;
use async_trait::async_trait;
use horon_agent_base::monitor::{SoftInterruptWakeSink, WakeSink};
use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock, broadcast, mpsc};
use tokio::time::timeout;

struct EnvGuard {
    prev_home: Option<OsString>,
    prev_runtime_dir: Option<OsString>,
    prev_socket: Option<OsString>,
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        if let Some(value) = &self.prev_home {
            crate::env::set_var("HORON_HOME", value);
        } else {
            crate::env::remove_var("HORON_HOME");
        }
        if let Some(value) = &self.prev_runtime_dir {
            crate::env::set_var("HORON_AGENT_RUNTIME_DIR", value);
        } else {
            crate::env::remove_var("HORON_AGENT_RUNTIME_DIR");
        }
        if let Some(value) = &self.prev_socket {
            crate::env::set_var("HORON_AGENT_SOCKET", value);
        } else {
            crate::env::remove_var("HORON_AGENT_SOCKET");
        }
    }
}

fn configure_test_env(root: &tempfile::TempDir) -> EnvGuard {
    let prev_home = std::env::var_os("HORON_HOME");
    let prev_runtime_dir = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
    let prev_socket = std::env::var_os("HORON_AGENT_SOCKET");
    let home_dir = root.path().join("home");
    let runtime_dir = root.path().join("runtime");
    std::fs::create_dir_all(&home_dir).expect("create home dir");
    std::fs::create_dir_all(&runtime_dir).expect("create runtime dir");
    crate::env::set_var("HORON_HOME", &home_dir);
    crate::env::set_var("HORON_AGENT_RUNTIME_DIR", &runtime_dir);
    crate::env::remove_var("HORON_AGENT_SOCKET");
    EnvGuard {
        prev_home,
        prev_runtime_dir,
        prev_socket,
    }
}

#[derive(Default, Clone)]
struct StreamingMockProvider {
    responses: Arc<StdMutex<Vec<Vec<StreamEvent>>>>,
}

impl StreamingMockProvider {
    fn queue_response(&self, response: Vec<StreamEvent>) {
        self.responses
            .lock()
            .expect("streaming mock response queue lock")
            .push(response);
    }
}

#[async_trait]
impl Provider for StreamingMockProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let response = self
            .responses
            .lock()
            .expect("streaming mock response queue lock")
            .remove(0);
        Ok(Box::pin(tokio_stream::iter(response.into_iter().map(Ok))))
    }

    fn name(&self) -> &str {
        "test"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

async fn test_agent(provider: Arc<dyn Provider>) -> Arc<Mutex<Agent>> {
    let registry = Registry::new(provider.clone()).await;
    Arc::new(Mutex::new(Agent::new(provider, registry)))
}

#[allow(clippy::type_complexity)]
fn empty_swarm_status_state() -> (
    Arc<RwLock<HashMap<String, std::collections::HashSet<String>>>>,
    Arc<RwLock<std::collections::VecDeque<super::SwarmEvent>>>,
    Arc<std::sync::atomic::AtomicU64>,
    broadcast::Sender<super::SwarmEvent>,
) {
    let (swarm_event_tx, _) = broadcast::channel(16);
    (
        Arc::new(RwLock::new(HashMap::new())),
        Arc::new(RwLock::new(std::collections::VecDeque::new())),
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        swarm_event_tx,
    )
}

fn attached_swarm_member(session_id: &str, event_tx: mpsc::UnboundedSender<ServerEvent>) -> SwarmMember {
    SwarmMember {
        session_id: session_id.to_string(),
        event_tx,
        event_txs: HashMap::new(),
        working_dir: None,
        swarm_id: None,
        swarm_enabled: false,
        status: "ready".to_string(),
        detail: None,
        friendly_name: Some("otter".to_string()),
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
        task_label: None,
    }
}

fn persisted_headless_member(session_id: &str, swarm_id: &str, status: &str, detail: &str) -> SwarmMember {
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    SwarmMember {
        session_id: session_id.to_string(),
        event_tx,
        event_txs: HashMap::new(),
        working_dir: None,
        swarm_id: Some(swarm_id.to_string()),
        swarm_enabled: true,
        status: status.to_string(),
        detail: Some(detail.to_string()),
        friendly_name: Some(session_id.to_string()),
        report_back_to_session_id: None,
        latest_completion_report: None,
        role: "agent".to_string(),
        joined_at: Instant::now(),
        last_status_change: Instant::now(),
        is_headless: true,
        output_tail: None,
        todo_progress: None,
        todo_items: Vec::new(),
        runtime: crate::protocol::SwarmMemberRuntime::default(),
        task_label: None,
    }
}

#[tokio::test]
async fn background_task_wake_runs_live_session_immediately_when_idle() {
    // Wake routing reads `server.wake_mode` through the process-wide config
    // cache, and other tests in this binary switch `HORON_AGENT_WAKE_MODE` on
    // the same process. Without the env lock this test can observe
    // `external`, take the emit-only wake path, and never stream the turn.
    let _env_guard = crate::storage::lock_test_env();
    let provider = Arc::new(StreamingMockProvider::default());
    provider.queue_response(vec![
        StreamEvent::TextDelta("Build result processed.".to_string()),
        StreamEvent::MessageEnd { stop_reason: None },
    ]);
    let provider_dyn: Arc<dyn Provider> = provider.clone();
    let agent = test_agent(provider_dyn).await;
    let session_id = agent.lock().await.session_id().to_string();
    let sessions = Arc::new(RwLock::new(HashMap::from([(session_id.clone(), agent.clone())])));
    let soft_interrupt_queues: SessionInterruptQueues = Arc::new(RwLock::new(HashMap::new()));
    let (member_event_tx, mut member_event_rx) = mpsc::unbounded_channel();
    let swarm_members = Arc::new(RwLock::new(HashMap::from([(
        session_id.clone(),
        attached_swarm_member(&session_id, member_event_tx),
    )])));
    let task = BackgroundTaskCompleted {
        task_id: "bgwake".to_string(),
        tool_name: "bash".to_string(),
        display_name: None,
        session_id: session_id.clone(),
        status: BackgroundTaskStatus::Completed,
        exit_code: Some(0),
        output_preview: "done\n".to_string(),
        output_file: std::env::temp_dir().join("bgwake.output"),
        duration_secs: 1.4,
        notify: true,
        wake: true,
    };

    let (swarms_by_id, event_history, event_counter, swarm_event_tx) = empty_swarm_status_state();
    dispatch_background_task_completion(
        &task,
        &sessions,
        &soft_interrupt_queues,
        &super::live_turn::LiveTurnSwarmContext::new(
            &swarm_members,
            &swarms_by_id,
            &event_history,
            &event_counter,
            &swarm_event_tx,
        ),
    )
    .await;

    let notification = timeout(Duration::from_secs(2), async {
        loop {
            match member_event_rx.recv().await {
                Some(ServerEvent::Notification {
                    notification_type,
                    message,
                    ..
                }) => return (notification_type, message),
                Some(_) => continue,
                None => panic!("member stream closed before notification"),
            }
        }
    })
    .await
    .expect("background task notification should arrive promptly");

    match notification.0 {
        NotificationType::Message { scope, .. } => {
            assert_eq!(scope.as_deref(), Some("background_task"));
        }
        other => panic!("unexpected notification type: {other:?}"),
    }
    assert!(notification.1.contains("**Background task** `bgwake`"));

    let streamed = timeout(Duration::from_secs(2), async {
        loop {
            match member_event_rx.recv().await {
                Some(ServerEvent::TextDelta { text }) if text.contains("Build result processed.") => {
                    return text;
                }
                Some(_) => continue,
                None => panic!("member stream closed before wake ran"),
            }
        }
    })
    .await
    .expect("wake delivery should start streaming promptly");
    assert!(streamed.contains("Build result processed."));

    let guard = agent.lock().await;
    assert!(guard.messages().iter().any(|message| {
        message.role == Role::User && message.content_preview().contains("**Background task** `bgwake`")
    }));
}

/// A monitor's wake starts a turn in an idle session and is closed in the input
/// journal, and a report its agent did not ask to be woken by joins the
/// conversation without a turn.
#[tokio::test(flavor = "multi_thread")]
async fn monitor_wakes_and_quiet_reports_reach_an_idle_session() -> Result<()> {
    let _env_guard = crate::storage::lock_test_env();
    let temp = tempfile::TempDir::new()?;
    let _env = configure_test_env(&temp);
    let provider = StreamingMockProvider::default();
    provider.queue_response(vec![
        StreamEvent::TextDelta("Change reviewed.".to_string()),
        StreamEvent::MessageEnd { stop_reason: None },
    ]);
    let agent = test_agent(Arc::new(provider)).await;
    let session_id = agent.lock().await.session_id().to_string();
    let sessions = Arc::new(RwLock::new(HashMap::from([(session_id.clone(), agent.clone())])));
    let queues: SessionInterruptQueues = Arc::new(RwLock::new(HashMap::new()));
    let (event_tx, mut events) = mpsc::unbounded_channel();
    let members = Arc::new(RwLock::new(HashMap::from([(
        session_id.clone(),
        attached_swarm_member(&session_id, event_tx),
    )])));
    let (swarms, history, counter, swarm_event_tx) = empty_swarm_status_state();
    let swarm = super::live_turn::LiveTurnSwarmContext::new(&members, &swarms, &history, &counter, &swarm_event_tx);

    let mut bus = Bus::global().subscribe();
    SoftInterruptWakeSink::new(&session_id)
        .enqueue("wake-1", "monitor m1: the file changed")
        .expect("the journal takes the wake");
    let message = loop {
        if let BusEvent::MonitorWake {
            session_id: woken,
            message,
        } = bus.recv().await?
            && woken == session_id
        {
            break message;
        }
    };
    dispatch_monitor_wake(&session_id, message, &sessions, &queues, &swarm).await;
    timeout(Duration::from_secs(10), async {
        while !matches!(events.recv().await, Some(ServerEvent::Done { .. }) | None) {}
    })
    .await
    .expect("the wake runs a turn");
    let recovery = crate::durable_input_runtime::recover_blocking(&session_id).expect("the journal opens");
    assert!(recovery.pending.is_empty(), "a delivered wake is not queued again");

    let report = SwarmAwaitCompleted {
        session_id: session_id.clone(),
        completed: true,
        summary: "Review finished".to_string(),
        notification: "Review finished\n\n[P1] a.rs:1".to_string(),
        notify: true,
        wake: false,
    };
    // The turn hands its lock over just after `Done`.
    drop(agent.lock().await);
    dispatch_swarm_await_completion(&report, &sessions, &queues, &swarm).await;
    let shown = timeout(Duration::from_secs(2), async {
        loop {
            if let ServerEvent::Notification { message, .. } = events.recv().await.expect("the member stream is open") {
                return message;
            }
        }
    })
    .await
    .expect("the user is shown the report");
    assert!(shown.contains("[P1] a.rs:1"), "{shown}");
    let messages = agent.lock().await.messages().to_vec();
    let said: Vec<String> = messages.iter().map(|message| message.content_preview()).collect();
    assert!(said.iter().any(|text| text.contains("the file changed")), "{said:?}");
    assert!(said.last().is_some_and(|text| text.contains("[P1] a.rs:1")), "{said:?}");
    Ok(())
}

#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "test intentionally serializes process-wide HORON_HOME/env state across async recovery assertions"
)]
async fn startup_recovery_resumes_interrupted_headless_sessions_after_reload() -> Result<()> {
    let _storage_guard = crate::storage::lock_test_env();
    let temp = tempfile::TempDir::new()?;
    let _env = configure_test_env(&temp);

    let provider = Arc::new(StreamingMockProvider::default());
    for _ in 0..2 {
        provider.queue_response(vec![
            StreamEvent::TextDelta("continued after reload".to_string()),
            StreamEvent::MessageEnd { stop_reason: None },
        ]);
    }

    let mut initiator = crate::session::Session::create(None, Some("initiator".to_string()));
    // The store validates tool identity order, so the interrupted result needs
    // the assistant tool call that produced it before it can be persisted.
    initiator.add_message(
        Role::Assistant,
        vec![crate::message::ContentBlock::ToolUse {
            id: "tool_reload".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({"command": "sleep 1"}),
            thought_signature: None,
        }],
    );
    initiator.add_message(
        Role::User,
        vec![crate::message::ContentBlock::ToolResult {
            tool_use_id: "tool_reload".to_string(),
            content: "[Tool 'bash' interrupted by server reload after 0.2s]".to_string(),
            is_error: Some(true),
            verdict: None,
        }],
    );
    initiator.save()?;

    ReloadContext {
        task_context: Some("Verify multi-session reload recovery".to_string()),
        version_before: "old-build".to_string(),
        version_after: "new-build".to_string(),
        session_id: initiator.id.clone(),
        timestamp: "2026-04-19T00:00:00Z".to_string(),
    }
    .save()?;

    let mut peer = crate::session::Session::create(None, Some("peer".to_string()));
    peer.add_message(
        Role::Assistant,
        vec![crate::message::ContentBlock::ToolUse {
            id: "tool_bash".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({"command": "sleep 1"}),
            thought_signature: None,
        }],
    );
    peer.add_message(
        Role::User,
        vec![crate::message::ContentBlock::ToolResult {
            tool_use_id: "tool_bash".to_string(),
            content: "[Tool 'bash' interrupted by server reload after 0.2s]".to_string(),
            is_error: Some(true),
            verdict: None,
        }],
    );
    peer.save()?;

    let swarm_id = "swarm-reload-recovery";
    persist_swarm_state_snapshot(
        swarm_id,
        None,
        None,
        &[
            persisted_headless_member(&initiator.id, swarm_id, "running", "bash tool"),
            persisted_headless_member(&peer.id, swarm_id, "running", "bash tool"),
        ],
    );

    let server = Server::new(provider.clone());
    {
        let members = server.swarm_state.members.read().await;
        assert_eq!(
            members.get(&initiator.id).map(|member| member.status.as_str()),
            Some("crashed"),
            "persisted running headless sessions should load as crashed before recovery"
        );
        assert_eq!(
            members.get(&peer.id).map(|member| member.status.as_str()),
            Some("crashed")
        );
    }

    server.recover_headless_sessions_on_startup().await;

    timeout(Duration::from_secs(5), async {
        loop {
            let sessions = server.sessions.read().await;
            let Some(initiator_agent) = sessions.get(&initiator.id).cloned() else {
                drop(sessions);
                tokio::time::sleep(Duration::from_millis(25)).await;
                continue;
            };
            let Some(peer_agent) = sessions.get(&peer.id).cloned() else {
                drop(sessions);
                tokio::time::sleep(Duration::from_millis(25)).await;
                continue;
            };
            drop(sessions);

            let initiator_done = {
                let guard = initiator_agent.lock().await;
                guard.messages().iter().any(|message| {
                    message.role == Role::Assistant && message.content_preview().contains("continued after reload")
                })
            };
            let peer_done = {
                let guard = peer_agent.lock().await;
                guard.messages().iter().any(|message| {
                    message.role == Role::Assistant && message.content_preview().contains("continued after reload")
                })
            };
            let statuses_ready = {
                let members = server.swarm_state.members.read().await;
                members.get(&initiator.id).map(|member| member.status.as_str()) == Some("ready")
                    && members.get(&peer.id).map(|member| member.status.as_str()) == Some("ready")
            };

            if initiator_done && peer_done && statuses_ready {
                break;
            }

            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("headless reload recovery should resume both sessions");

    assert!(
        ReloadContext::peek_for_session(&initiator.id)?.is_none(),
        "initiator reload context should be consumed by headless recovery"
    );

    Ok(())
}

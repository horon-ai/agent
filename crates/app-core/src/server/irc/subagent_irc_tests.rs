//! Tests for `subagents` mode (`task` tool children): immediate zero-prompt
//! bidirectional IRC between parent and child and between sibling children,
//! standalone fallback bus isolation, root-only broadcast, parent external
//! consent inheritance, and `wait` auto-wakeup on child IRC questions.

use super::consent;
use super::local_peers;
use super::test_support::{Fixture, NeverDeliver, TestEnv, install_bus, member};
use crate::agent::Agent;
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::{Registry, ToolContext, ToolExecutionMode};
use async_trait::async_trait;
use futures::stream;
use horon_agent_agent_runtime::SoftInterruptQueue;
use horon_agent_irc_core::{IrcError, IrcLimits, SendRequest, WaitFilter, WaitOutcome, global};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

fn tool_ctx(session_id: &str, call_id: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: "msg-subagent-irc".to_string(),
        tool_call_id: call_id.to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

#[tokio::test]
async fn subagent_parent_child_and_siblings_exchange_irc_immediately_in_standalone_mode() {
    let _env = TestEnv::new("[tools]\nirc = true\n");
    global::clear();
    let provider: Arc<dyn Provider> = Arc::new(ScriptedTaskProvider {
        turns: Arc::new(StdMutex::new(VecDeque::new())),
    });
    let registry = Registry::new(provider).await;

    let parent_id = "sub-parent-standalone";
    let parent_queue = SoftInterruptQueue::new();
    let scout_queue = SoftInterruptQueue::new();
    let check_queue = SoftInterruptQueue::new();

    let scout_guard = local_peers::register_child(
        "sub-child-scout",
        parent_id,
        "scout",
        Some("/repo/app".to_string()),
        scout_queue.clone(),
        Some(parent_queue.clone()),
    );
    let check_guard = local_peers::register_child(
        "sub-child-check",
        parent_id,
        "checker",
        Some("/repo/app".to_string()),
        check_queue.clone(),
        Some(parent_queue.clone()),
    );

    // Unrelated session outside the task family still gets the daemon-required error.
    let unrelated = registry
        .execute("irc", json!({"action": "list"}), tool_ctx("unrelated-standalone", "c0"))
        .await
        .expect_err("unrelated standalone session must not see the task bus");
    assert!(unrelated.to_string().contains("not hosted by a horon-agent daemon"));

    // Child -> parent via `to="parent"` succeeds with zero prompts.
    let out = registry
        .execute(
            "irc",
            json!({"action": "send", "to": "parent", "message": "found bug at line 42"}),
            tool_ctx("sub-child-scout", "c1"),
        )
        .await
        .expect("child -> parent send succeeds");
    assert!(out.output.contains("injected"), "{}", out.output);
    {
        let pending = parent_queue.lock().expect("parent queue");
        assert_eq!(pending.len(), 1);
        assert!(pending[0].content.contains("handle=\"scout\""));
        assert!(pending[0].content.contains("found bug at line 42"));
        assert!(!pending[0].urgent, "child -> parent is non-urgent");
    }

    // Parent -> child via handle is urgent.
    registry
        .execute(
            "irc",
            json!({"action": "send", "to": scout_guard.handle(), "message": "also inspect tests"}),
            tool_ctx(parent_id, "c2"),
        )
        .await
        .expect("parent -> child send succeeds");
    {
        let pending = scout_queue.lock().expect("scout queue");
        assert_eq!(pending.len(), 1);
        assert!(pending[0].urgent, "parent -> child direct message must be urgent");
        assert!(pending[0].content.contains("also inspect tests"));
    }

    // Sibling -> sibling via handle succeeds immediately (non-urgent).
    registry
        .execute(
            "irc",
            json!({"action": "send", "to": check_guard.handle(), "message": "run parser check"}),
            tool_ctx("sub-child-scout", "c3"),
        )
        .await
        .expect("sibling -> sibling send succeeds");
    {
        let pending = check_queue.lock().expect("checker queue");
        assert_eq!(pending.len(), 1);
        assert!(!pending[0].urgent, "sibling message is non-urgent");
        assert!(pending[0].content.contains("run parser check"));
    }

    // Child `to="all"` broadcast is rejected; root parent `to="all"` reaches both children.
    let child_bcast = registry
        .execute(
            "irc",
            json!({"action": "send", "to": "all", "message": "spam"}),
            tool_ctx("sub-child-scout", "c4"),
        )
        .await
        .expect_err("child broadcast must be rejected");
    assert!(child_bcast.to_string().contains("only a root session can broadcast"));

    let root_bcast = registry
        .execute(
            "irc",
            json!({"action": "send", "to": "all", "message": "wrap up"}),
            tool_ctx(parent_id, "c5"),
        )
        .await
        .expect("root parent broadcast succeeds");
    assert!(root_bcast.output.contains("sub-child-scout: injected"));
    assert!(root_bcast.output.contains("sub-child-check: injected"));

    // Drop guards and verify cleanup removes the family from the standalone bus.
    drop(scout_guard);
    drop(check_guard);
    assert!(local_peers::active_children(parent_id).is_empty());
    assert!(local_peers::active_bus_for(parent_id).is_none());
}

#[tokio::test]
async fn subagent_child_inherits_parent_external_consent_and_cannot_bypass() {
    let _env = TestEnv::new("[tools]\nirc = true\n");
    consent::registry().clear_for_tests();

    let fixture = Fixture::new();
    let (parent_member, _prx) = member("root-a", Some("session:root-a"), "running", Some("alpha"), None);
    let (ext_member, _erx) = member("root-b", Some("session:root-b"), "ready", Some("beta"), None);
    fixture.add(parent_member).await;
    fixture.add(ext_member).await;
    let bus = install_bus(
        Arc::new(fixture.directory()),
        Arc::new(NeverDeliver),
        IrcLimits::default(),
    );

    let child_queue = SoftInterruptQueue::new();
    let _guard = local_peers::register_child("task-child-of-a", "root-a", "scout", None, child_queue, None);

    // Without parent consent, the child targeting external `root-b` must fail closed.
    let err = bus
        .send(SendRequest {
            from: Arc::from("task-child-of-a"),
            to: "root-b".to_string(),
            body: "ping external".to_string(),
            reply_to: None,
            progress: false,
            wake_relay: false,
            nonce: None,
            hop: 0,
        })
        .await
        .expect_err("child must not bypass parent external consent");
    assert!(matches!(err, IrcError::Unauthorized { .. }), "got {err}");

    // Once parent root `root-a` allows `root-b`, its child inherits that grant immediately.
    consent::registry().allow_peer("root-a", "root-b");
    let report = bus
        .send(SendRequest {
            from: Arc::from("task-child-of-a"),
            to: "root-b".to_string(),
            body: "ping external after allow".to_string(),
            reply_to: None,
            progress: false,
            wake_relay: false,
            nonce: None,
            hop: 0,
        })
        .await
        .expect("child inherits parent root external allow");
    assert_eq!(report.receipts.len(), 1);
    assert_eq!(bus.unread_count("root-b"), 1);
}

struct ScriptedTaskProvider {
    turns: Arc<StdMutex<VecDeque<Vec<StreamEvent>>>>,
}

#[async_trait]
impl Provider for ScriptedTaskProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        let next = self.turns.lock().expect("script lock").pop_front().unwrap_or_else(|| {
            vec![
                StreamEvent::TextDelta("done".to_string()),
                StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".to_string()),
                },
            ]
        });
        Ok(Box::pin(stream::iter(next.into_iter().map(Ok))))
    }

    fn name(&self) -> &str {
        "scripted-task"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            turns: Arc::clone(&self.turns),
        })
    }
}

#[tokio::test]
async fn task_tool_child_sends_irc_to_parent_and_wait_wakes_on_message() {
    let _env = TestEnv::new("[tools]\nirc = true\n");
    global::clear();

    // Child turn 1 calls `irc send to=parent`, turn 2 returns final answer.
    let turns = Arc::new(StdMutex::new(VecDeque::from([
        vec![
            StreamEvent::ToolUseStart {
                id: "child-call-1".to_string(),
                name: "irc".to_string(),
            },
            StreamEvent::ToolInputDelta(
                json!({
                    "action": "send",
                    "to": "parent",
                    "message": "need schema choice before continuing"
                })
                .to_string(),
            ),
            StreamEvent::ToolUseEnd,
            StreamEvent::MessageEnd {
                stop_reason: Some("tool_use".to_string()),
            },
        ],
        vec![
            StreamEvent::TextDelta("finished after parent notice".to_string()),
            StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".to_string()),
            },
        ],
    ])));
    let provider: Arc<dyn Provider> = Arc::new(ScriptedTaskProvider { turns });
    let registry = Registry::new(Arc::clone(&provider)).await;
    let mut parent_agent = Agent::new_with_initial_working_dir(Arc::clone(&provider), registry.clone(), None);
    parent_agent.set_persistent_runtime(true);
    let parent_id = parent_agent.session_id().to_string();
    let parent_queue = parent_agent.soft_interrupt_queue();

    // Run `task` blocking=true: child runs with `irc` in CHILD_TOOLS and sends to parent!
    let output = registry
        .execute(
            "task",
            json!({
                "blocking": true,
                "tasks": [{"name": "schema-scout", "task": "Inspect schema and message parent."}]
            }),
            tool_ctx(&parent_id, "parent-task-call"),
        )
        .await
        .expect("task tool succeeds");

    let metadata = output.metadata.expect("task metadata");
    assert_eq!(metadata["tasks"][0]["status"], "completed");
    assert_eq!(metadata["tasks"][0]["handle"], "schema-scout");
    {
        let mut pending = parent_queue.lock().expect("parent queue");
        assert!(
            pending.iter().any(
                |msg| msg.content.contains("need schema choice") && msg.content.contains("handle=\"schema-scout\"")
            ),
            "parent must receive child's mid-run IRC message: {:?}",
            pending.iter().map(|m| &m.content).collect::<Vec<_>>()
        );
        // Drain the soft-interrupt queue just as a real parent turn does before
        // invoking `wait`, so `IrcBus::wait` blocks on the next child message.
        pending.clear();
    }

    // Verify `wait(task_ids=[...])` auto-arms IRC messages when watching a running `"task"` job.
    let (hold_tx, hold_rx) = tokio::sync::oneshot::channel::<()>();
    let job = crate::background::global()
        .spawn_with_notify_for_tool_call(
            "task",
            Some("task: long-child".to_string()),
            &parent_id,
            true,
            true,
            "spawn-call",
            None,
            None,
            move |_out| async move {
                drop(hold_rx.await);
                Ok(crate::background::TaskResult::completed(Some(0)))
            },
        )
        .await
        .expect("spawn task job");

    let child_queue = SoftInterruptQueue::new();
    let _child_guard = local_peers::register_child(
        "task-child-waiter",
        &parent_id,
        "long-child",
        None,
        child_queue,
        Some(parent_queue.clone()),
    );
    let parent_bus = local_peers::active_bus_for(&parent_id).expect("standalone bus active");
    let wait_parent = parent_id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let _ = parent_bus
            .send(SendRequest {
                from: Arc::from("task-child-waiter"),
                to: wait_parent,
                body: "quick question from task child".to_string(),
                reply_to: None,
                progress: false,
                wake_relay: false,
                nonce: None,
                hop: 0,
            })
            .await;
    });

    // Parent calls `wait` WITHOUT passing `messages: true`; `"task"` auto-arms IRC wakeup!
    let wait_output = tokio::time::timeout(
        Duration::from_secs(5),
        registry.execute(
            "wait",
            json!({"action": "wait", "task_id": job.task_id, "max_wait_seconds": 5}),
            tool_ctx(&parent_id, "wait-call"),
        ),
    )
    .await
    .expect("wait wakes before deadline")
    .expect("wait returns Ok");
    let wait_meta = wait_output.metadata.expect("wait metadata");
    assert_eq!(
        wait_meta["wait_reason"].as_str(),
        Some("message"),
        "wait on a task job must wake on child IRC message: {wait_meta}"
    );
    assert!(
        wait_output.output.contains("quick question from task child"),
        "wait output must contain the child IRC message envelope: {}",
        wait_output.output
    );
    drop(hold_tx);
    // Confirm parent wait on active child directly via `IrcBus::wait`.
    let bus_again = local_peers::active_bus_for(&parent_id).expect("bus");
    let child_id = "task-child-waiter";
    let sender_bus = Arc::clone(&bus_again);
    let parent_target = parent_id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let _ = sender_bus
            .send(SendRequest {
                from: Arc::from(child_id),
                to: parent_target,
                body: "direct child ping".to_string(),
                reply_to: None,
                progress: false,
                wake_relay: false,
                nonce: None,
                hop: 0,
            })
            .await;
    });
    let outcome = bus_again
        .wait(
            &parent_id,
            WaitFilter {
                from: None,
                direct_only: true,
            },
            Duration::from_secs(2),
            std::future::pending(),
        )
        .await;
    assert!(matches!(outcome, WaitOutcome::Message(msg) if msg.body.as_ref() == "direct child ping"));
}

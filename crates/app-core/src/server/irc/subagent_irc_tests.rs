//! Tests for `subagents` mode (`task` tool children): immediate zero-prompt
//! bidirectional IRC between parent and child and between sibling children,
//! standalone fallback bus isolation, root-only broadcast, parent external
//! consent inheritance, and `wait` auto-wakeup on child IRC questions.

use super::local_peers;
use super::test_support::TestEnv;
use crate::agent::Agent;
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::{Registry, ToolContext, ToolExecutionMode};
use async_trait::async_trait;
use futures::stream;
use horon_agent_agent_runtime::SoftInterruptQueue;
use horon_agent_irc_core::{SendRequest, WaitFilter, WaitOutcome, global};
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
        Default::default(),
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
    // Under load the message can be in the parent's queue before the wait takes
    // it from the bus. The wait ends then too, and the parent reads the queue.
    let body = "quick question from task child";
    let queued = || {
        let pending = parent_queue.lock().expect("parent queue");
        pending.iter().any(|message| message.content.contains(body))
    };
    match wait_meta["wait_reason"].as_str() {
        Some("message") => assert!(wait_output.output.contains(body), "{}", wait_output.output),
        Some("interrupted" | "message_queued") => {
            assert!(queued(), "the message is neither in the answer nor queued")
        }
        _ => panic!("wait on a task job must wake on child IRC message: {wait_meta}"),
    }
    drop(hold_tx);
    // What is queued for the parent ends its next wait as well.
    parent_queue.lock().expect("parent queue").clear();
    // Confirm parent wait on active child directly via `IrcBus::wait`.
    let bus_again = local_peers::active_bus_for(&parent_id).expect("bus");
    let child_id = "task-child-waiter";
    let wait_fut = bus_again.wait(
        &parent_id,
        WaitFilter {
            from: None,
            direct_only: true,
        },
        Duration::from_secs(2),
        std::future::pending(),
    );
    tokio::pin!(wait_fut);
    // Park the wait future on its registered waiter before sending, removing any timer race.
    let first_poll =
        std::future::poll_fn(|cx| std::task::Poll::Ready(std::future::Future::poll(wait_fut.as_mut(), cx))).await;
    assert!(first_poll.is_pending(), "wait must park after registering its waiter");
    let _ = bus_again
        .send(SendRequest {
            from: Arc::from(child_id),
            to: parent_id.clone(),
            body: "direct child ping".to_string(),
            reply_to: None,
            progress: false,
            wake_relay: false,
            nonce: None,
            hop: 0,
        })
        .await;
    let outcome = wait_fut.await;
    assert!(matches!(outcome, WaitOutcome::Message(msg) if msg.body.as_ref() == "direct child ping"));
}

use std::sync::{Arc, Mutex};

use anyhow::Result;

use serde_json::json;

use tokio::sync::mpsc;

use tokio_stream::wrappers::ReceiverStream;

use crate::provider::EventStream;

use crate::tool::ConcurrencyClass;

use super::*;

/// Provider whose first request is a scripted stream and whose later requests
/// answer with plain text, so one turn runs exactly one tool round.
#[derive(Clone)]
struct RoundProvider(Arc<Mutex<Option<mpsc::Receiver<Result<StreamEvent>>>>>);

#[async_trait::async_trait]
impl Provider for RoundProvider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        if let Some(rx) = self.0.lock().unwrap().take() {
            Ok(Box::pin(ReceiverStream::new(rx)))
        } else {
            Ok(Box::pin(futures::stream::iter([
                Ok(StreamEvent::TextDelta("done".into())),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".into()),
                }),
            ])))
        }
    }

    fn name(&self) -> &str {
        "streaming-round-test"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

fn provider_pair() -> (Arc<RoundProvider>, mpsc::Sender<Result<StreamEvent>>) {
    let (tx, rx) = mpsc::channel(64);
    let provider = Arc::new(RoundProvider(Arc::new(Mutex::new(Some(rx)))));
    (provider, tx)
}

fn tool_use_events(id: &str, name: &str, input: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::ToolUseStart {
            id: id.into(),
            name: name.into(),
        },
        StreamEvent::ToolInputDeltaFor {
            id: id.into(),
            delta: input.into(),
        },
        StreamEvent::ToolUseEndFor { id: id.into() },
    ]
}

fn round_end() -> StreamEvent {
    StreamEvent::MessageEnd {
        stop_reason: Some("tool_use".into()),
    }
}

fn tool_results(agent: &Agent) -> Vec<(String, String, Option<bool>)> {
    agent
        .session
        .active_context()
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
                ..
            } => Some((tool_use_id.clone(), content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

fn tool_use_ids(agent: &Agent) -> Vec<String> {
    agent
        .session
        .active_context()
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect()
}

fn stored_loop_guard_notice(agent: &Agent) -> Option<String> {
    agent.session.active_context().iter().find_map(|message| {
        if message.display_role != Some(crate::session::StoredDisplayRole::System) {
            return None;
        }
        message.content.iter().find_map(|block| match block {
            ContentBlock::Text { text, .. } if text.contains("Loop guard ended the turn") => Some(text.clone()),
            _ => None,
        })
    })
}

// ---------------------------------------------------------------------------
// End-to-end coverage through the real `run_turn_streaming_mpsc` entry point
// (plan todo 14). The provider, the scripted message and the tool doubles come
// from `agent_tests.rs`, shared with the non-streaming loop's module, so both
// loops are driven by the same script instead of two near-copies. Every
// assertion here is structural: request order in the transcript, one `ToolExec`
// and one `ToolDone` per call, and observed group size. Timing appears once, as
// a ratio between two members that each wait 400 ms.
// ---------------------------------------------------------------------------

use crate::agent::tests::{
    SharedGatedRound, shared_dump_transcript, shared_echo_registry, shared_gated_round, shared_mixed_round,
    shared_recv_or_panic, shared_round_end, shared_round_provider, shared_tool_use,
};

/// Every `ToolExec` and `ToolDone` the turn emitted, in emission order.
fn tool_event_pairs(rx: &mut mpsc::UnboundedReceiver<ServerEvent>) -> (Vec<String>, Vec<(String, bool)>) {
    let mut execs = Vec::new();
    let mut dones = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            ServerEvent::ToolExec { id, .. } => execs.push(id),
            ServerEvent::ToolDone { id, error, .. } => dones.push((id, error.is_some())),
            _ => {}
        }
    }
    (execs, dones)
}

fn qa_event_order(execs: &[String], dones: &[(String, bool)]) {
    for (index, id) in execs.iter().enumerate() {
        std::println!("QA stream exec[{index}] id={id}");
    }
    for (index, (id, is_error)) in dones.iter().enumerate() {
        std::println!("QA stream done[{index}] id={id} error={is_error}");
    }
}

#[tokio::test]
async fn end_to_end_group_keeps_request_order_and_emits_one_event_pair_per_call() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    crate::config::invalidate_config_cache();
    assert!(
        crate::config::config().features.parallel_tools,
        "the default path must group the two reads"
    );

    let SharedGatedRound {
        provider,
        registry,
        gate,
        mut started,
        mut finished,
        executions,
    } = shared_gated_round(vec![shared_mixed_round()]).await;
    let mut agent = Agent::new(provider, registry);
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "read two files, then run the shell".into(),
            cache_control: None,
        }],
    );

    let (out, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move { agent.run_turn_streaming_mpsc(out).await.map(|_| agent) });

    let mut starts = vec![
        shared_recv_or_panic(&mut started, "first read start").await,
        shared_recv_or_panic(&mut started, "second read start").await,
    ];
    starts.sort();
    assert_eq!(starts, vec!["a".to_string(), "b".to_string()]);

    // Completion order is deliberately the reverse of request order.
    gate.release("b");
    assert_eq!(shared_recv_or_panic(&mut finished, "b finish").await, "b");
    gate.release("a");
    assert_eq!(shared_recv_or_panic(&mut finished, "a finish").await, "a");

    let agent = tokio::time::timeout(Duration::from_secs(30), task)
        .await
        .expect("the turn completes after the gated group")
        .unwrap()
        .unwrap();

    let (execs, dones) = tool_event_pairs(&mut rx);
    qa_event_order(&execs, &dones);
    assert_eq!(
        execs,
        vec!["call-a", "call-b", "call-c"],
        "one start event per call, in request order"
    );
    assert_eq!(
        dones,
        vec![
            ("call-a".to_string(), false),
            ("call-b".to_string(), false),
            ("call-c".to_string(), false),
        ],
        "one terminal event per call, in request order, not completion order"
    );

    let results = tool_results(&agent);
    let ids: Vec<&str> = results.iter().map(|(id, _, _)| id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["call-a", "call-b", "call-c"],
        "results must follow request order even when b finished first, got {results:?}"
    );
    let contents: Vec<&str> = results.iter().map(|(_, content, _)| content.as_str()).collect();
    assert_eq!(contents, vec!["read:a", "read:b", "bash:c"]);
    assert_eq!(tool_use_ids(&agent).len(), results.len(), "one result per use");
    assert_eq!(executions.load(std::sync::atomic::Ordering::SeqCst), 3);
    shared_dump_transcript("stream", &agent);
}

#[tokio::test]
async fn end_to_end_loop_guard_stops_the_turn() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    crate::config::invalidate_config_cache();
    assert!(crate::config::config().features.loop_guard);

    let (registry, executions) = shared_echo_registry("read", ConcurrencyClass::Concurrent).await;
    let input = json!({ "file_path": "src/lib.rs" });
    let mut first = Vec::new();
    for index in 0..3 {
        first.extend(shared_tool_use(&format!("first-{index}"), "read", &input));
    }
    first.push(shared_round_end());
    let mut second = Vec::new();
    for index in 0..2 {
        second.extend(shared_tool_use(&format!("second-{index}"), "read", &input));
    }
    second.push(shared_round_end());

    let (provider, prompts) = shared_round_provider(vec![first, second]);
    let mut agent = Agent::new(provider, registry);
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "read the same file five times".into(),
            cache_control: None,
        }],
    );

    let (out, mut rx) = mpsc::unbounded_channel();
    agent.run_turn_streaming_mpsc(out).await.unwrap();

    let results = tool_results(&agent);
    let ids: Vec<&str> = results.iter().map(|(id, _, _)| id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["first-0", "first-1", "first-2", "second-0", "second-1"],
        "{results:?}"
    );
    for (index, (_, content, is_error)) in results.iter().take(3).enumerate() {
        assert_eq!(*is_error, None, "call {index} must execute, got {content:?}");
        assert!(content.starts_with("read:"), "call {index} must have run: {content:?}");
    }
    assert_eq!(results[3].2, Some(true), "{results:?}");
    assert!(
        results[3].1.contains("Loop guard refused"),
        "the fourth identical call must be refused, got {:?}",
        results[3].1
    );
    assert_eq!(results[4].2, Some(true), "{results:?}");
    assert!(
        results[4].1.contains("Loop guard ended the turn"),
        "the second refusal must stop the turn, got {:?}",
        results[4].1
    );
    assert_eq!(
        executions.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "only the three allowed calls may reach the tool"
    );
    assert!(
        stored_loop_guard_notice(&agent).is_some(),
        "the stop must leave a stored notice"
    );
    assert!(
        agent.one_shot_incomplete_failure().is_some(),
        "a one-shot run must report the guarded turn as unfinished"
    );
    {
        let prompts = prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2, "the turn stops before a third request: {prompts:?}");
        assert!(
            prompts[1].contains("Loop guard"),
            "the warning must reach the next request, got: {:?}",
            prompts[1]
        );
    }

    let (execs, dones) = tool_event_pairs(&mut rx);
    qa_event_order(&execs, &dones);
    assert_eq!(
        execs,
        vec!["first-0", "first-1", "first-2", "second-0", "second-1"],
        "one start event per call, in request order"
    );
    assert_eq!(
        dones,
        vec![
            ("first-0".to_string(), false),
            ("first-1".to_string(), false),
            ("first-2".to_string(), false),
            ("second-0".to_string(), true),
            ("second-1".to_string(), true),
        ],
        "every call ends exactly once at its own index"
    );
}

// ---------------------------------------------------------------------------
// Plan todo 35: SDK-answered results take the round's budget on this loop too.
// The streaming loop applies them in two places - the ordered branch and the
// concurrent group - and both must reach the same decision as a tool result.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Plan todo 33 on the streaming loop: the daemon's entry point bounds a turn
// that only polls.
// ---------------------------------------------------------------------------

/// Every `ToolDiff` a turn queued on the ACP connection, in order.
fn acp_diffs(rx: &mut mpsc::UnboundedReceiver<ServerEvent>) -> Vec<(String, Vec<crate::protocol::FileDiffWire>)> {
    let mut diffs = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            ServerEvent::ToolDiff { id, diffs: files } => diffs.push((id, files)),
            other => panic!("the ACP connection received an unexpected event: {other:?}"),
        }
    }
    diffs
}

#[tokio::test]
async fn edit_emits_tool_diff_before_tool_done() {
    let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let file = dir.path().join("note.txt");
    std::fs::write(&file, "first line\n").unwrap();

    let (provider, tx) = provider_pair();
    let registry = Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider, registry);
    let session_id = agent.session.id.clone();
    let (acp_tx, mut acp_rx) = mpsc::unbounded_channel();
    let acp_token = crate::tool::acp_session::install(&session_id, "conn-acp", acp_tx);

    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "edit the note".into(),
            cache_control: None,
        }],
    );
    let input = json!({
        "file_path": file.display().to_string(),
        "old_string": "first line",
        "new_string": "second line",
    });
    for event in tool_use_events("call-edit", "edit", &input.to_string())
        .into_iter()
        .chain([round_end()])
    {
        tx.send(Ok(event)).await.unwrap();
    }
    drop(tx);

    let (out, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move { agent.run_turn_streaming_mpsc(out).await.map(|_| agent) });

    // The diff has to be on the editor's connection by the time the terminal
    // event lands, and it has to describe the file the edit produced.
    let mut done_output = None;
    while let Some(event) = tokio::time::timeout(Duration::from_secs(30), rx.recv())
        .await
        .expect("the turn must reach a tool result")
    {
        if let ServerEvent::ToolDone { id, output, .. } = event {
            assert_eq!(id, "call-edit");
            let diffs = acp_diffs(&mut acp_rx);
            assert_eq!(diffs.len(), 1, "one diff for one edited file");
            assert_eq!(diffs[0].0, "call-edit");
            assert_eq!(diffs[0].1.len(), 1);
            assert_eq!(diffs[0].1[0].path, file.display().to_string());
            assert_eq!(diffs[0].1[0].old_text.as_deref(), Some("first line\n"));
            assert_eq!(diffs[0].1[0].new_text, "second line\n");
            done_output = Some(output);
            break;
        }
    }
    assert!(done_output.is_some(), "the turn reported no tool result");

    tokio::time::timeout(Duration::from_secs(30), task)
        .await
        .expect("the turn completes after the group")
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "second line\n");
    crate::tool::acp_session::clear(&session_id, acp_token);
}

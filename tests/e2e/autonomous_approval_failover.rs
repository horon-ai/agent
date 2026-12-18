//! End-to-end coverage for todo 13 of the autonomous approval and failover plan.
//!
//! These tests assert observable effects (a persisted wait record, a recorded
//! resume marker in the session's event log, a stored transcript, a route that
//! actually moved) rather than the text a queued mock response returned. A tool
//! call rejected by the allow-list still advances the turn loop, so a
//! response-text assertion would pass with the feature dead.

use crate::test_support::*;
use horon_agent::ambient::BlockedApprovalStore;
use horon_agent::ambient_runner::AmbientRunnerHandle;
use horon_agent::config::Config;
use horon_agent::safety::{SafetySystem, record_permission_via_file};
use horon_agent::session::Session;
use horon_agent::tool::ambient::init_safety_system;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn isolated_home() -> PathBuf {
    PathBuf::from(std::env::var_os("HORON_HOME").expect("setup_test_env sets HORON_HOME"))
}

fn write_config(body: &str) {
    std::fs::write(isolated_home().join("config.toml"), body).expect("write config.toml");
    Config::invalidate_cache();
}

fn text_response(text: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::TextDelta(text.to_string()),
        StreamEvent::MessageEnd {
            stop_reason: Some("end_turn".to_string()),
        },
    ]
}

fn read_json_file(path: &Path) -> Value {
    let raw = std::fs::read_to_string(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

/// Bounded wait on a durable state change. It fails at the deadline instead of
/// passing on a timing coincidence, and the state it waits on is the assertion.
async fn wait_for(mut check: impl FnMut() -> bool, deadline: Duration, what: &str) -> Result<()> {
    let start = Instant::now();
    while start.elapsed() < deadline {
        if check() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    anyhow::bail!("timed out after {deadline:?} waiting for {what}")
}

/// Whether the session's own event log records a resume turn for `request_id`.
///
/// The marker is a `MetadataChanged` event, so this reads the same durable
/// original the session loads from. Counting it here is what makes the
/// assertion below fail when the marker is not recorded at all, which a
/// transcript-only check would miss.
fn resume_marker_recorded(session_id: &str, request_id: &str) -> bool {
    Session::journal_has_resume_key(session_id, request_id).expect("the event log is readable")
}

fn resume_prompts(session_id: &str) -> usize {
    Session::load(session_id)
        .map(|session| {
            session
                .active_context()
                .iter()
                .filter(|message| {
                    message.content.iter().any(
                        |block| matches!(block, ContentBlock::Text { text, .. } if text.starts_with("[Resume after approval]")),
                    )
                })
                .count()
        })
        .unwrap_or(0)
}

fn text_block_count(session_id: &str, needle: &str) -> usize {
    Session::load(session_id)
        .map(|session| {
            session
                .active_context()
                .iter()
                .flat_map(|message| message.content.iter())
                .filter(|block| matches!(block, ContentBlock::Text { text, .. } if text == needle))
                .count()
        })
        .unwrap_or(0)
}

/// The stored result text of one tool call, or `None` when it produced none.
///
/// A call whose wait never blocked still records a result (the "queued"
/// text), so this text separates a real decision from the queue path; the
/// model's reply text does not, because the loop advances either way.
fn tool_result_text(session_id: &str, tool_call_id: &str) -> Option<String> {
    let session = Session::load(session_id).ok()?;
    session
        .active_context()
        .iter()
        .flat_map(|message| message.content.iter())
        .find_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id, content, ..
            } if tool_use_id == tool_call_id => Some(content.clone()),
            _ => None,
        })
}

/// The scenario owns its own runtime so the ambient runner loop it starts is
/// aborted when the scenario ends. That loop never returns on its own, and a
/// leaked one would read whichever `HORON_HOME` a later test installed.
fn on_dedicated_runtime<F, T>(future: F) -> T
where
    F: std::future::Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("scenario runtime");
        runtime.block_on(future)
    })
    .join()
    .expect("scenario thread panicked")
}

// ---------------------------------------------------------------------------
// A. clientless approval: wait -> external decision -> exactly one resume
// ---------------------------------------------------------------------------

static PERMISSION_NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();
static PERMISSION_SEEN: Mutex<Option<(String, String)>> = Mutex::new(None);

fn permission_notifier(action: &str, _description: &str, request_id: &str) {
    if let Ok(mut slot) = PERMISSION_SEEN.lock() {
        *slot = Some((action.to_string(), request_id.to_string()));
    }
    if let Some(notify) = PERMISSION_NOTIFY.get() {
        notify.notify_one();
    }
}

fn request_permission_tool_use(call_id: &str) -> Vec<StreamEvent> {
    let input = json!({
        "action": "create_pull_request",
        "description": "Open the release PR",
        "rationale": "The release branch is ready",
        "urgency": "normal",
        "wait": true
    })
    .to_string();
    vec![
        StreamEvent::ToolUseStart {
            id: call_id.to_string(),
            name: "request_permission".to_string(),
        },
        StreamEvent::ToolInputDelta(input),
        StreamEvent::ToolUseEnd,
        StreamEvent::MessageEnd {
            stop_reason: Some("tool_use".to_string()),
        },
    ]
}

#[test]
fn scenario_a_clientless_approval_resumes_once() {
    let _env = setup_test_env().expect("isolated home");
    let outcome: Result<()> = on_dedicated_runtime(async {
        write_config(
            "[tools]\nprofile = \"core\"\n\n[ambient]\napproval_for_clientless_runs = true\napproval_timeout_secs = 60\n",
        );

        let provider = Arc::new(MockProvider::new());
        provider.queue_response(request_permission_tool_use("call_perm_1"));
        provider.queue_response(text_response("Approved and continued."));
        provider.queue_response(text_response("Resumed after approval."));
        let provider_dyn: Arc<dyn Provider> = provider.clone();

        let registry = Registry::new(provider_dyn.clone()).await;
        let mut agent = Agent::new(provider_dyn.clone(), registry);

        let visible = agent.tool_definitions_for_debug().await;
        assert!(
            visible.iter().any(|definition| definition.name == "request_permission"),
            "a clientless run must see request_permission in its model-visible tool list: {:?}",
            visible
                .iter()
                .map(|definition| definition.name.as_str())
                .collect::<Vec<_>>()
        );

        let session_id = agent.session_id().to_string();
        let runner = AmbientRunnerHandle::new(Arc::new(SafetySystem::new()));
        init_safety_system(runner.safety().clone());
        horon_agent::safety::register_permission_notifier(permission_notifier);
        if let Ok(mut slot) = PERMISSION_SEEN.lock() {
            *slot = None;
        }
        let notify = PERMISSION_NOTIFY.get_or_init(tokio::sync::Notify::new);
        let notified = notify.notified();
        tokio::pin!(notified);
        assert!(runner.start(provider_dyn).await, "the ambient runner loop must start");

        let turn = tokio::spawn(async move {
            let response = agent.run_once_capture("Request permission").await;
            agent.mark_closed();
            response
        });

        timeout(Duration::from_secs(20), notified)
            .await
            .map_err(|_| anyhow::anyhow!("the tool never announced its permission request"))?;
        let (action, request_id) = PERMISSION_SEEN
            .lock()
            .unwrap()
            .clone()
            .expect("the notifier records the request");

        let queue = read_json_file(&isolated_home().join("safety").join("queue.json"));
        let entry = queue
            .as_array()
            .and_then(|entries| entries.iter().find(|entry| entry["id"] == request_id.as_str()))
            .expect("the pending request is persisted");
        assert_eq!(entry["action"], action);
        assert_eq!(action, "create_pull_request");
        assert_eq!(
            entry["context"]["tool_call_id"], "call_perm_1",
            "the request context names the tool call that is waiting"
        );

        let store = BlockedApprovalStore::open_default().expect("approval store");
        let record = store
            .get(&request_id)
            .expect("read the wait record")
            .expect("a wait=true call records its blocked approval");
        assert_eq!(record.session_id, session_id);
        assert_eq!(
            record.waiter_pid,
            Some(std::process::id()),
            "the waiting tool owns the record"
        );

        record_permission_via_file(
            &request_id,
            true,
            "file",
            Some("approved from another process".to_string()),
        )
        .expect("an external approver records the decision");

        turn.await.expect("turn task").expect("the waiting turn continues");

        // The queued reply text is not evidence: a tool call that never blocked
        // still advances the loop and consumes it, so the same text comes back
        // with the wait path dead. The stored tool result is the effect: a
        // call that did not wait records the "queued" text instead of the
        // decision the external approver recorded.
        let result_text = tool_result_text(&session_id, "call_perm_1").expect("the waiting call stores its result");
        assert!(
            result_text.starts_with("Permission approved:"),
            "the waiting tool returns the external decision, not the queue path: {result_text}"
        );
        assert!(
            result_text.contains("approved from another process"),
            "the result carries the approver's message: {result_text}"
        );

        runner.nudge();
        wait_for(
            || resume_marker_recorded(&session_id, &request_id),
            Duration::from_secs(15),
            "the resume marker in the session's event log",
        )
        .await?;
        wait_for(
            || {
                store
                    .get(&request_id)
                    .ok()
                    .flatten()
                    .and_then(|record| record.outcome)
                    .as_deref()
                    == Some("resumed")
            },
            Duration::from_secs(15),
            "the resumed wait record",
        )
        .await?;

        assert!(
            resume_marker_recorded(&session_id, &request_id),
            "exactly one resume turn is recorded for the request"
        );
        assert_eq!(resume_prompts(&session_id), 1, "the session is continued exactly once");
        assert_eq!(
            text_block_count(&session_id, "Resumed after approval."),
            1,
            "the resumed turn actually ran"
        );
        Ok(())
    });
    outcome.expect("scenario A");
}

// ---------------------------------------------------------------------------
// B. autonomous failover: the route moves and the switch is announced once
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// C. exhaustion: the cap is named, the resend count is exact, the budget lasts
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// D. streaming rollback: partial output is rolled back, never duplicated
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// E. human verdict: a run that stopped for a person resumes when one rules
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// F. a second stop is a stop: a spent verdict cannot reopen it
// ---------------------------------------------------------------------------

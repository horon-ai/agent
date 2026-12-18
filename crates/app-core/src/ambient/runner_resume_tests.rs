//! Resume-once tests for blocked approvals.
//!
//! Every test asserts the invariant the plan names, not merely that a call
//! returned `Ok`: a session is continued **exactly once** for an approval (and
//! exactly zero times for a denial), counted from the session transcript and,
//! independently, from the provider's turn counter.

use super::persistence::{ExecClaimOutcome, ResumeExecClaimStore, ResumeExecState};
use super::resume::{RESUME_EXEC_ATTEMPT_CAP, resume_exec_lease};
use super::runner::AmbientRunnerHandle;
use super::{BlockedApproval, BlockedApprovalStore};
use crate::message::{ContentBlock, Message, Role, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::safety::SafetySystem;
use crate::session::{Session, SessionStatus};
use anyhow::Result;
use async_trait::async_trait;
use horon_agent_time::Timestamp;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// Isolates `~/.horon` for one test and serializes env mutation.
struct TestHome {
    previous: Option<std::ffi::OsString>,
    _dir: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl TestHome {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let dir = tempfile::tempdir().expect("temp home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        crate::config::Config::invalidate_cache();
        Self {
            previous,
            _dir: dir,
            _lock: lock,
        }
    }

    #[cfg(unix)]
    fn path(&self) -> std::path::PathBuf {
        self._dir.path().to_path_buf()
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

/// A provider that answers every turn with one line and counts its turns.
#[derive(Clone, Default)]
struct CountingProvider {
    turns: Arc<AtomicUsize>,
    reply: Arc<StdMutex<String>>,
}

impl CountingProvider {
    fn new() -> Self {
        Self {
            turns: Arc::new(AtomicUsize::new(0)),
            reply: Arc::new(StdMutex::new("continued".to_string())),
        }
    }

    fn replying(text: &str) -> Self {
        let provider = Self::new();
        *provider.reply.lock().expect("reply lock") = text.to_string();
        provider
    }

    fn turns(&self) -> usize {
        self.turns.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Provider for CountingProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        self.turns.fetch_add(1, Ordering::SeqCst);
        let reply = self.reply.lock().expect("reply lock").clone();
        let stream = async_stream::stream! {
            yield Ok(StreamEvent::TextDelta(reply));
            yield Ok(StreamEvent::MessageEnd { stop_reason: None });
        };
        Ok(Box::pin(stream))
    }

    fn name(&self) -> &str {
        "counting"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

fn closed_session(id: &str) -> Session {
    let mut session = Session::create_with_id(id.to_string(), None, Some("Blocked run".to_string()));
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "Do the long job".to_string(),
            cache_control: None,
        }],
    );
    session.add_message(
        Role::Assistant,
        vec![ContentBlock::Text {
            text: "Working on it".to_string(),
            cache_control: None,
        }],
    );
    session.status = SessionStatus::Closed;
    session.save().expect("save session");
    session
}

fn record(session_id: &str, request_id: &str) -> BlockedApproval {
    BlockedApproval {
        session_id: session_id.to_string(),
        request_id: request_id.to_string(),
        created_at: Timestamp::now(),
        ..BlockedApproval::default()
    }
}

/// How many resume turns the session transcript holds.
///
/// This is the invariant itself: the recorded marker says a turn was created,
/// and the transcript says how many actually reached the model.
fn resume_turns(session_id: &str) -> usize {
    Session::load(session_id)
        .expect("load session")
        .active_context()
        .iter()
        .filter(|message| {
            message.content.iter().any(
                |block| matches!(block, ContentBlock::Text { text, .. } if text.starts_with("[Resume after approval]")),
            )
        })
        .count()
}

/// How many marker events the session's event log holds for `request_id`.
///
/// The marker is a `MetadataChanged` event, so this reads the same durable
/// original the session loads from. The read-back API dedupes by key, so only a
/// count over the log itself can show that a duplicate append did not happen.
fn resume_marker_events(session_id: &str, request_id: &str) -> usize {
    let log = Session::load(session_id)
        .expect("load session")
        .event_log_path()
        .expect("event log path");
    let needle = format!("\"resume_key\":\"{request_id}\"");
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| line.contains(&needle))
        .count()
}

fn runner() -> AmbientRunnerHandle {
    AmbientRunnerHandle::new(Arc::new(SafetySystem::new()))
}

fn store() -> BlockedApprovalStore {
    BlockedApprovalStore::open_default().expect("approval store")
}

/// Collect the events emitted to one session, in order.
fn event_sink(session_id: &str) -> tokio::sync::mpsc::UnboundedReceiver<crate::protocol::ServerEvent> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    crate::server::register_session_event_sink(session_id, tx);
    rx
}

fn drain(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::protocol::ServerEvent>,
) -> Vec<crate::protocol::ServerEvent> {
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    events
}

// ---------------------------------------------------------------------------
// (1)(2) an approval resumes once, and a second pass resumes zero times
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_approval_resumes_the_session_exactly_once() {
    let _home = TestHome::new();
    let session = closed_session("sess_resume_once");
    let request_id = "req_resume_once";
    store().add(record(&session.id, request_id)).expect("add record");

    let runner = runner();
    runner
        .safety()
        .record_decision(request_id, true, "file", None)
        .expect("record approval");

    let provider = CountingProvider::new();
    let provider_dyn: Arc<dyn Provider> = Arc::new(provider.clone());
    runner.resume_blocked_approvals(&provider_dyn).await;

    assert_eq!(
        resume_turns(&session.id),
        1,
        "an approval must continue the run exactly once"
    );
    assert_eq!(
        provider.turns(),
        1,
        "the model must be called for exactly one resumed turn"
    );
    assert!(Session::journal_has_resume_key(&session.id, request_id).unwrap());

    let stored = store().get(request_id).unwrap().expect("record present");
    assert_eq!(stored.outcome.as_deref(), Some("resumed"));
    assert!(stored.resumed_at.is_some(), "the record must show when it resumed");
    assert_eq!(
        stored.pending_event.as_ref().and_then(|event| event.get("approved")),
        Some(&serde_json::Value::Bool(true)),
        "an ApprovalResolved event must be recorded for the client"
    );

    // (2) the next loop iteration must not resume it again.
    runner.resume_blocked_approvals(&provider_dyn).await;
    assert_eq!(
        resume_turns(&session.id),
        1,
        "a second pass must not resume the run again"
    );
    assert_eq!(provider.turns(), 1);
}

// ---------------------------------------------------------------------------
// (3) a live waiter lease keeps the runner out
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// (4) an expired lease hands the run over
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// (6) a denial resumes zero times
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_denial_resumes_zero_times() {
    let _home = TestHome::new();
    let session = closed_session("sess_denied");
    let request_id = "req_denied";
    store().add(record(&session.id, request_id)).expect("add record");

    let runner = runner();
    runner
        .safety()
        .record_decision(request_id, false, "file", None)
        .expect("record denial");

    let provider = CountingProvider::new();
    let provider_dyn: Arc<dyn Provider> = Arc::new(provider.clone());
    runner.resume_blocked_approvals(&provider_dyn).await;

    assert_eq!(
        resume_turns(&session.id),
        0,
        "a denial must never re-run work a person refused"
    );
    assert_eq!(provider.turns(), 0);

    let stored = store().get(request_id).unwrap().expect("record present");
    assert_eq!(stored.outcome.as_deref(), Some("denied"));
    assert_eq!(
        stored.pending_event.as_ref().and_then(|event| event.get("approved")),
        Some(&serde_json::Value::Bool(false))
    );

    // And a later pass still must not resume it.
    runner.resume_blocked_approvals(&provider_dyn).await;
    assert_eq!(resume_turns(&session.id), 0);
}

// ---------------------------------------------------------------------------
// (7) a decision another process wrote is observed
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// (8) journal idempotency
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// (9-e)(9-f) inline outcomes
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// (9-j) per-call human verdicts
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// (9-g) an unverified side effect stops the run
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_unverifiable_side_effect_stops_the_run_for_a_human() {
    let _home = TestHome::new();
    let mut session = closed_session("sess_unverifiable");
    // A tool that started and never recorded a result: whether the side effect
    // happened is unknown.
    session.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "call_risky_write".to_string(),
            name: "write".to_string(),
            input: serde_json::json!({"path": "notes/out.md", "content": "x"}),
            thought_signature: None,
        }],
    );
    session.save().expect("save session");
    let request_id = "req_unverifiable";
    store().add(record(&session.id, request_id)).expect("add record");

    let runner = runner();
    let mut events = event_sink(&session.id);
    runner
        .safety()
        .record_decision(request_id, true, "file", None)
        .expect("record approval");

    let provider: Arc<dyn Provider> = Arc::new(CountingProvider::replying(
        "[resume-unverifiable] call_risky_write no trace of the write on disk",
    ));
    runner.resume_blocked_approvals(&provider).await;

    assert_eq!(resume_turns(&session.id), 1, "the turn runs once, then stops");
    let stored = store().get(request_id).unwrap().expect("record present");
    assert_eq!(
        stored.outcome.as_deref(),
        Some("needs-human"),
        "an unverifiable side effect must wait for a person"
    );

    let emitted = drain(&mut events);
    assert_eq!(
        emitted
            .iter()
            .filter(|event| matches!(event, crate::protocol::ServerEvent::RunNeedsHumanResume { .. }))
            .count(),
        1,
        "the stop must be announced exactly once: {emitted:?}"
    );

    // Nothing resumes it again while a person has not decided.
    runner.resume_blocked_approvals(&provider).await;
    assert_eq!(resume_turns(&session.id), 1);
}

// ---------------------------------------------------------------------------
// (11) attempt budget exhaustion escalates once
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// (9-b)(9-d) a created turn that never ran
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_created_turn_that_never_ran_is_executed_without_a_new_turn() {
    let _home = TestHome::new();
    let session = closed_session("sess_created_not_run");
    let request_id = "req_created_not_run";
    store().add(record(&session.id, request_id)).expect("add record");

    // A previous process created the turn (the key is durable) and died before
    // running it.
    Session::append_resume_key(&session.id, request_id).expect("append key");

    let runner = runner();
    runner
        .safety()
        .record_decision(request_id, true, "file", None)
        .expect("record approval");

    let provider: Arc<dyn Provider> = Arc::new(CountingProvider::new());
    runner.resume_blocked_approvals(&provider).await;

    assert_eq!(
        resume_turns(&session.id),
        1,
        "the created turn must be executed, not duplicated"
    );
    assert_eq!(
        resume_marker_events(&session.id, request_id),
        1,
        "no second turn may be created for the same key"
    );
    let exec = ResumeExecClaimStore::open_default()
        .expect("exec claim store")
        .try_acquire(
            request_id,
            Timestamp::now(),
            resume_exec_lease(),
            RESUME_EXEC_ATTEMPT_CAP,
        )
        .expect("read exec claim");
    match exec {
        ExecClaimOutcome::Done(claim) => {
            assert_eq!(claim.state, ResumeExecState::Done);
            assert_eq!(claim.exec_attempts, 1, "one execution was spent");
        }
        other => panic!("the execution claim must be closed as done, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// (12) concurrent passes still create one turn
// ---------------------------------------------------------------------------

#[tokio::test]
async fn concurrent_resume_passes_create_one_turn() {
    let _home = TestHome::new();
    let session = closed_session("sess_concurrent");
    let request_id = "req_concurrent";
    store().add(record(&session.id, request_id)).expect("add record");

    let runner = runner();
    runner
        .safety()
        .record_decision(request_id, true, "file", None)
        .expect("record approval");

    let provider: Arc<dyn Provider> = Arc::new(CountingProvider::new());
    let first = runner.resume_blocked_approvals(&provider);
    let second = runner.resume_blocked_approvals(&provider);
    tokio::join!(first, second);

    assert_eq!(
        resume_turns(&session.id),
        1,
        "two passes must not double-resume one request"
    );
    assert_eq!(resume_marker_events(&session.id, request_id), 1);
}

// ---------------------------------------------------------------------------
// (15) orphan reconciliation
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// (9-i) a pending event is kept until a client acknowledges it
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[path = "runner_resume_crash_tests.rs"]
mod crash_tests;

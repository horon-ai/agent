//! Tests for the clientless approval wait: the tool result, the durable wait
//! record and the delivered events are asserted, not merely `Ok`.

use super::*;
use crate::server::register_session_event_sink;
use crate::tool::ToolExecutionMode;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::mpsc;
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
        // Own the store root and its mode before any writer can create it
        // first: the event store accepts only a 0700 root, and a directory that
        // another test's writer created with the default umask is refused as
        // "unsafe or non-private path" for the rest of this test.
        let sessions = dir.path().join("sessions");
        horon_agent_platform::fs::create_private_dir(&sessions).expect("private store root");
        crate::config::Config::invalidate_cache();
        Self {
            previous,
            _dir: dir,
            _lock: lock,
        }
    }
}

impl TestHome {}

impl Drop for TestHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

fn context(session_id: &str, tool_call_id: &str) -> ToolContext {
    ToolContext {
        session_id: session_id.to_string(),
        message_id: "message-1".to_string(),
        tool_call_id: tool_call_id.to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

fn permission_input(wait: bool) -> Value {
    json!({
        "action": "push",
        "description": "Push the release branch",
        "rationale": "Ship the release",
        "wait": wait,
    })
}

fn wait_settings(timeout_secs: u64) -> ApprovalSettings {
    ApprovalSettings::for_test(Duration::from_secs(timeout_secs), ApprovalDefault::Deny, true)
}

fn record_for(request_id: &str) -> BlockedApproval {
    BlockedApprovalStore::open_default()
        .expect("open the approval record store")
        .get(request_id)
        .expect("read the approval records")
        .unwrap_or_else(|| panic!("a wait record must exist for {request_id}"))
}

struct DeliveredEvents {
    pending: Vec<ServerEvent>,
    resolved: Vec<ServerEvent>,
    others: Vec<ServerEvent>,
}

fn drain_events(rx: &mut mpsc::UnboundedReceiver<ServerEvent>, request_id: &str) -> DeliveredEvents {
    let mut delivered = DeliveredEvents {
        pending: Vec::new(),
        resolved: Vec::new(),
        others: Vec::new(),
    };
    while let Ok(event) = rx.try_recv() {
        match &event {
            ServerEvent::ApprovalPending { request_id: id, .. } if id == request_id => delivered.pending.push(event),
            ServerEvent::ApprovalResolved { request_id: id, .. } if id == request_id => delivered.resolved.push(event),
            _ => delivered.others.push(event),
        }
    }
    delivered
}

/// Polls the call once, so the queue entry, wait record and pending event are
/// written, without letting the call finish.
async fn poll_once<F: std::future::Future>(future: std::pin::Pin<&mut F>) -> Option<F::Output> {
    tokio::select! {
        biased;
        output = future => Some(output),
        _ = tokio::task::yield_now() => None,
    }
}

#[tokio::test]
async fn wait_true_returns_the_decision_instead_of_queued() {
    let _home = TestHome::new();
    let session_id = "approval-wait-approved";
    let (tx, mut rx) = mpsc::unbounded_channel();
    register_session_event_sink(session_id, tx);

    let system = Arc::new(SafetySystem::new());
    let call = execute_request_permission(
        permission_input(true),
        context(session_id, "call-approved"),
        Arc::clone(&system),
        wait_settings(30),
    );
    tokio::pin!(call);

    assert!(
        poll_once(call.as_mut()).await.is_none(),
        "a waiting call must not finish before a decision exists"
    );

    let pending = system.pending_requests();
    assert_eq!(pending.len(), 1, "exactly one request is queued");
    let request_id = pending[0].id.clone();
    assert!(pending[0].wait);
    assert_eq!(
        pending[0].context.as_ref().expect("request context")["tool_call_id"],
        "call-approved",
        "the queue entry must name the tool call that is blocked"
    );
    assert!(
        pending[0].expires_at.is_some(),
        "the request must carry the wait deadline"
    );

    let record = record_for(&request_id);
    assert_eq!(record.session_id, session_id);
    assert_eq!(record.request_id, request_id);
    assert_eq!(record.waiter_pid, Some(std::process::id()));
    assert!(record.waiter_started_at.is_some());
    assert!(
        record.waiter_lease_expires_at.is_some(),
        "the waiter must hold a lease the runner can respect"
    );
    assert_eq!(record.owner_epoch, 0);
    assert!(record.outcome.is_none(), "nothing is decided yet");
    assert!(
        record.tool_verdicts.is_empty(),
        "the tool must not invent per-call human verdicts"
    );

    system
        .record_decision(&request_id, true, "file", Some("looks good".to_string()))
        .expect("record the approval");

    let output = call.await.expect("an approved call returns a tool result").output;
    assert!(
        output.contains("Permission approved"),
        "the result must report the decision, got: {output}"
    );
    assert!(output.contains("looks good"), "got: {output}");
    assert!(!output.contains("queued"), "an approved wait is not queued: {output}");

    let record = record_for(&request_id);
    assert_eq!(record.outcome.as_deref(), Some("inline"));
    assert_eq!(record.inline_approved, Some(true));
    assert!(record.inline_at.is_some());
    assert!(record.decided_at.is_some());
    assert_eq!(record.waiter_pid, None, "the waiter released the record");
    assert_eq!(record.waiter_lease_expires_at, None);
    assert!(record.tool_verdicts.is_empty());

    // Plan C4: the resolved event is recorded before it is emitted, and it
    // stays recorded after the emit because nothing acknowledges it yet.
    let pending_event = record
        .pending_event
        .as_ref()
        .expect("the resolved event must be on the record before it is emitted");
    assert_eq!(pending_event["request_id"], serde_json::json!(request_id));
    assert_eq!(pending_event["approved"], serde_json::json!(true));
    assert_eq!(pending_event["via"], serde_json::json!("file"));
    assert_eq!(pending_event["resolved_by"], serde_json::json!("tool"));

    let delivered = drain_events(&mut rx, &request_id);
    assert_eq!(
        delivered.pending.len(),
        1,
        "ApprovalPending must be delivered exactly once"
    );
    assert_eq!(
        delivered.resolved.len(),
        1,
        "ApprovalResolved must be delivered exactly once"
    );
    assert!(delivered.others.is_empty(), "unexpected events: {:?}", delivered.others);
    match &delivered.resolved[0] {
        ServerEvent::ApprovalResolved {
            approved,
            via,
            resolved_by,
            ..
        } => {
            assert!(approved);
            assert_eq!(via, "file");
            assert_eq!(resolved_by, "tool");
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Notification ordering: the alert must never precede the wait record
// ---------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn an_unanswered_wait_applies_the_default_and_says_so() {
    let _home = TestHome::new();
    let session_id = "approval-wait-timeout";
    let (tx, mut rx) = mpsc::unbounded_channel();
    register_session_event_sink(session_id, tx);

    let system = Arc::new(SafetySystem::new());
    let call = execute_request_permission(
        permission_input(true),
        context(session_id, "call-timeout"),
        Arc::clone(&system),
        wait_settings(45),
    );
    tokio::pin!(call);

    assert!(poll_once(call.as_mut()).await.is_none());
    let request_id = system.pending_requests()[0].id.clone();

    let output = call.await.expect("a timeout is a normal result").output;
    assert!(
        output.contains("configured default (deny)"),
        "the timeout must name the default it applied, got: {output}"
    );
    assert!(
        output.contains("not a human decision"),
        "a timeout must not read as a person denying the action, got: {output}"
    );
    assert!(
        !output.starts_with("Permission denied"),
        "the timeout text must be distinguishable from a human denial, got: {output}"
    );

    let decision = system
        .decision_for(&request_id)
        .expect("the timeout records a decision");
    assert!(!decision.approved);
    assert_eq!(decision.decided_via, "timeout_default");

    let record = record_for(&request_id);
    assert_eq!(record.outcome.as_deref(), Some("inline"));
    assert_eq!(record.inline_approved, Some(false));
    assert!(record.decided_at.is_some());
    assert_eq!(record.waiter_pid, None);

    let delivered = drain_events(&mut rx, &request_id);
    assert_eq!(delivered.pending.len(), 1);
    assert_eq!(delivered.resolved.len(), 1);
    assert!(delivered.others.is_empty(), "unexpected events: {:?}", delivered.others);
    match &delivered.resolved[0] {
        ServerEvent::ApprovalResolved { approved, via, .. } => {
            assert!(!approved);
            assert_eq!(via, "timeout_default");
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Turn-loop contract: a takeover stops the message, an ordinary error does not
// ---------------------------------------------------------------------------

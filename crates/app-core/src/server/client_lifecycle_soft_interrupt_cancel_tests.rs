#![cfg_attr(test, allow(clippy::await_holding_lock))]
//! Cancelling a queued soft interrupt by its caller id.
//!
//! A durably accepted interrupt lives in two places: the input journal and the
//! session's live queue. A cancel has to remove both, or the next turn drains
//! the queued copy, the journal refuses to start it, and it lingers as a dead
//! in-flight entry whose commit fails at the end of every turn.

use super::*;
use horon_agent_agent_runtime::{SoftInterruptMessage, SoftInterruptQueue};

struct IsolatedHome {
    previous: Option<std::ffi::OsString>,
    _dir: tempfile::TempDir,
}

impl IsolatedHome {
    fn new() -> Self {
        let dir = tempfile::TempDir::new().expect("temp home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        Self { previous, _dir: dir }
    }
}

impl Drop for IsolatedHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

#[tokio::test]
async fn cancelling_a_durable_interrupt_also_empties_the_live_queue() {
    let _guard = crate::storage::lock_test_env();
    let _home = IsolatedHome::new();
    let mut session = crate::session::Session::create(None, None);
    session.save().expect("save the session");
    let session_id = session.id.clone();

    let accepted = crate::durable_input_runtime::accept_message(
        &session_id,
        SoftInterruptMessage {
            content: "never mind".to_string(),
            images: Vec::new(),
            urgent: false,
            source: SoftInterruptSource::User,
            client_id: Some("client-a".to_string()),
            input_id: None,
        },
    )
    .await
    .expect("accept the interrupt durably");
    let control = SessionControlHandle::cancel_only(&session_id, SoftInterruptQueue::new(), InterruptSignal::new());
    assert!(control.enqueue_message(accepted));

    let (tx, mut rx) = mpsc::unbounded_channel();
    cancel_soft_interrupts_by_id(
        7,
        &session_id,
        &["client-a".to_string(), "gone".to_string()],
        &control,
        &tx,
    )
    .await;

    assert_eq!(
        control.pending_soft_interrupt_count(),
        0,
        "a cancelled interrupt must not stay queued for the next turn"
    );
    match rx.recv().await {
        Some(ServerEvent::SoftInterruptsCancelled {
            id,
            cancelled,
            not_queued,
        }) => {
            assert_eq!(id, 7);
            assert_eq!(cancelled, vec!["client-a".to_string()]);
            assert_eq!(not_queued, vec!["gone".to_string()]);
        }
        other => panic!("expected SoftInterruptsCancelled, got {other:?}"),
    }
}

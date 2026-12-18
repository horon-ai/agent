//! `delete_session` at the daemon: what it refuses and what it removes.
//!
//! The refusal rules are the safety property. A delete that ran under a live
//! writer could be followed by that writer appending to a file the caller was
//! told was gone, so every test here drives the real handler rather than a copy
//! of its conditions.

use super::handle_delete_session;
use crate::protocol::ServerEvent;
use crate::server::*;
/// A sandboxed home plus runtime dir, so no test reads or writes the real store.
/// Holds the process-global test env lock inside the struct until `Drop` finishes
/// restoring both environment variables and removes the temp dirs.
struct Sandbox {
    prev_home: Option<std::ffi::OsString>,
    prev_runtime: Option<std::ffi::OsString>,
    _home: tempfile::TempDir,
    _runtime: tempfile::TempDir,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Sandbox {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let home = tempfile::TempDir::new().expect("home");
        let runtime = tempfile::TempDir::new().expect("runtime");
        let prev_home = std::env::var_os("HORON_HOME");
        let prev_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
        crate::env::set_var("HORON_HOME", home.path());
        crate::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime.path());
        Self {
            prev_home,
            prev_runtime,
            _home: home,
            _runtime: runtime,
            _lock: lock,
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        match self.prev_home.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
        match self.prev_runtime.take() {
            Some(previous) => crate::env::set_var("HORON_AGENT_RUNTIME_DIR", previous),
            None => crate::env::remove_var("HORON_AGENT_RUNTIME_DIR"),
        }
    }
}

fn no_connections() -> Arc<RwLock<HashMap<String, ClientConnectionInfo>>> {
    Arc::new(RwLock::new(HashMap::new()))
}

fn no_sessions() -> SessionAgents {
    Arc::new(RwLock::new(HashMap::new()))
}

/// A stored transcript plus one file outside it, both keyed by the id.
fn seed_session(session_id: &str) -> Vec<std::path::PathBuf> {
    let home = crate::storage::horon_agent_dir().expect("home");
    let mut seeded = Vec::new();
    for path in [
        home.join("sessions").join(session_id),
        home.join("todos").join(format!("{session_id}.json")),
    ] {
        if path.extension().is_none() {
            // The store refuses a directory that is not owner-private, so the
            // fixture creates it the way the store itself does.
            crate::storage::create_store_dir(&path, true).expect("session dir");
            let events = path.join("events.jsonl");
            std::fs::write(&events, b"{}\n").expect("events");
            seeded.push(events);
            continue;
        } else {
            crate::storage::create_store_dir(path.parent().expect("parent"), true).expect("dir");
            std::fs::write(&path, b"state\n").expect("file");
        }
        seeded.push(path);
    }
    seeded
}

fn drain_events(rx: &mut mpsc::UnboundedReceiver<ServerEvent>) -> Vec<ServerEvent> {
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    events
}

#[tokio::test]
async fn an_unconfirmed_delete_is_refused_and_touches_nothing() {
    let _sandbox = Sandbox::new();
    let session_id = "delete_refuses_unconfirmed";
    let seeded = seed_session(session_id);
    let (tx, mut rx) = mpsc::unbounded_channel();

    handle_delete_session(7, session_id.into(), false, &no_sessions(), &no_connections(), &tx).await;

    match drain_events(&mut rx).as_slice() {
        [ServerEvent::Error { id: 7, message, .. }] => {
            assert!(message.contains("confirm"), "{message}");
        }
        other => panic!("expected one error for the refused delete, got {other:?}"),
    }
    for path in &seeded {
        assert!(path.exists(), "a refused delete leaves {} alone", path.display());
    }
}

#[tokio::test]
async fn an_invalid_session_id_is_refused() {
    let _sandbox = Sandbox::new();
    let (tx, mut rx) = mpsc::unbounded_channel();

    handle_delete_session(8, "../../etc".into(), true, &no_sessions(), &no_connections(), &tx).await;

    match drain_events(&mut rx).as_slice() {
        [ServerEvent::Error { id: 8, message, .. }] => assert!(message.contains("invalid"), "{message}"),
        other => panic!("expected an invalid-id error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_session_with_a_running_turn_is_refused() {
    let _sandbox = Sandbox::new();
    let session_id = "delete_refuses_running_turn";
    let seeded = seed_session(session_id);
    let _turn = crate::turn_cancel_registry::register_active_turn(
        session_id,
        horon_agent_agent_runtime::InterruptSignal::new(),
    );
    let (tx, mut rx) = mpsc::unbounded_channel();

    handle_delete_session(9, session_id.into(), true, &no_sessions(), &no_connections(), &tx).await;

    match drain_events(&mut rx).as_slice() {
        [ServerEvent::Error { id: 9, message, .. }] => assert!(message.contains("open"), "{message}"),
        other => panic!("expected the open-session refusal, got {other:?}"),
    }
    for path in &seeded {
        assert!(path.exists(), "{} survives a refused delete", path.display());
    }
}

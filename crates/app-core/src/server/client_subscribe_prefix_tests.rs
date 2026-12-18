//! Session id prefix resolution on the daemon's Subscribe path.
//!
//! The bridge resolves a prefix for the harness API (see
//! `harness-api-server/src/session_prefix.rs`); these cover the daemon's own
//! path that ACP and direct clients use, so a prefix attaches correctly with
//! either protocol version.

#![allow(clippy::await_holding_lock)]
use super::*;
/// A request that names a session by some prefix of its id.
fn subscribe_to(target: &str) -> Request {
    Request::Subscribe {
        system_prompt: None,
        supports_user_response: false,
        supports_ask_requests: false,
        supports_permission_requests: false,
        id: 1,
        working_dir: Some(std::env::temp_dir().to_string_lossy().into_owned()),
        target_session_id: Some(target.to_string()),
        client_instance_id: None,
        client_has_local_history: false,
        allow_session_takeover: false,
        crash_on_disconnect: false,
        continue_on_disconnect: false,
        terminal_env: Vec::new(),
        acp: None,
        history_message_ids: false,
        a2ui: None,
        fresh_session: false,
        memory_protocol_mode: None,
    }
}

fn target_of(request: &Request) -> Option<&str> {
    match request {
        Request::Subscribe { target_session_id, .. } => target_session_id.as_deref(),
        _ => None,
    }
}

fn empty_sessions() -> SessionAgents {
    Arc::new(tokio::sync::RwLock::new(HashMap::new()))
}

/// Point the store at a fresh directory for the length of the test.
struct IsolatedHome {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl IsolatedHome {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let home = tempfile::TempDir::new().expect("isolated horon home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        Self {
            _home: home,
            previous,
            _lock: lock,
        }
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

fn store_session(id: &str) {
    let mut session = crate::session::Session::create_with_id(id.to_string(), None, None);
    session.working_dir = Some(std::env::temp_dir().to_string_lossy().into_owned());
    session.save_prepared().expect("persist the session for the scan");
}

#[tokio::test]
async fn a_unique_stored_prefix_resolves_on_subscribe() {
    let _home = IsolatedHome::new();
    store_session("session_fox_1790191044353_621ff7b9");
    let mut request = subscribe_to("session_fox");

    resolve_target_subscribe_prefix(&mut request, &empty_sessions())
        .await
        .expect("one stored match resolves");
    assert_eq!(target_of(&request), Some("session_fox_1790191044353_621ff7b9"));
}

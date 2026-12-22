//! Whether a session counts as attended while a client shows it.

use super::super::ensure_client_swarm_member;
use super::*;
use crate::server::session_has_attached_client;

/// Open `session_id` on `connection`, as a client's first subscribe and `/clear`
/// do.
async fn open_session(session_id: &str, connection: &str, members: &Arc<RwLock<HashMap<String, SwarmMember>>>) {
    let provider: Arc<dyn Provider> = Arc::new(MockProvider);
    let registry = Registry::new(Arc::clone(&provider)).await;
    let agent = build_test_agent_with_id(provider, registry, session_id, Vec::new());
    let (event_tx, _events) = mpsc::unbounded_channel();
    let (swarm_event_tx, _swarm_events) = broadcast::channel(4);
    ensure_client_swarm_member(
        session_id,
        connection,
        &None,
        &event_tx,
        &Arc::new(Mutex::new(agent)),
        false,
        members,
        &Arc::default(),
        &Arc::default(),
        &Arc::default(),
        &swarm_event_tx,
    )
    .await;
}

#[tokio::test]
async fn a_client_attends_the_one_session_it_shows() {
    let _home = crate::auth::test_sandbox::AuthTestSandbox::new().expect("isolated home");
    let members = Arc::default();

    open_session("session_attended_first", "window-one", &members).await;
    assert!(session_has_attached_client("session_attended_first"));

    open_session("session_attended_next", "window-one", &members).await;
    assert!(session_has_attached_client("session_attended_next"));
    assert!(!session_has_attached_client("session_attended_first"));
}

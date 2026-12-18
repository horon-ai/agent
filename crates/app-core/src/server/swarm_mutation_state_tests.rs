use super::{PersistedSwarmMutationResponse, SwarmMutationRuntime, begin_or_replay, finish_request, request_key};
use crate::protocol::ServerEvent;

struct RuntimeEnvGuard {
    _guard: std::sync::MutexGuard<'static, ()>,
    prev_runtime: Option<std::ffi::OsString>,
}

impl RuntimeEnvGuard {
    fn new() -> (Self, tempfile::TempDir) {
        let guard = crate::storage::lock_test_env();
        let temp = tempfile::TempDir::new().expect("create runtime dir");
        let prev_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
        crate::env::set_var("HORON_AGENT_RUNTIME_DIR", temp.path());
        (
            Self {
                _guard: guard,
                prev_runtime,
            },
            temp,
        )
    }
}

impl Drop for RuntimeEnvGuard {
    fn drop(&mut self) {
        if let Some(prev_runtime) = self.prev_runtime.take() {
            crate::env::set_var("HORON_AGENT_RUNTIME_DIR", prev_runtime);
        } else {
            crate::env::remove_var("HORON_AGENT_RUNTIME_DIR");
        }
    }
}

#[tokio::test]
async fn swarm_mutation_replays_persisted_spawn_response() {
    let (_env, _runtime_dir) = RuntimeEnvGuard::new();
    let runtime = SwarmMutationRuntime::default();
    let (client_tx, mut client_rx) = tokio::sync::mpsc::unbounded_channel();
    let key = request_key(
        "coord",
        "spawn",
        &["swarm-1".to_string(), "/repo".to_string(), "hello".to_string()],
    );

    let state = begin_or_replay(&runtime, &key, "spawn", "coord", 1, &client_tx)
        .await
        .expect("first request should start execution");
    finish_request(
        &runtime,
        &state,
        PersistedSwarmMutationResponse::Spawn {
            new_session_id: "child-1".to_string(),
        },
    )
    .await;

    let (retry_tx, mut retry_rx) = tokio::sync::mpsc::unbounded_channel();
    let replay = begin_or_replay(&runtime, &key, "spawn", "coord", 2, &retry_tx).await;
    assert!(replay.is_none(), "retry should replay persisted response");

    match client_rx.recv().await.expect("initial response") {
        ServerEvent::CommSpawnResponse { new_session_id, .. } => {
            assert_eq!(new_session_id, "child-1")
        }
        other => panic!("expected spawn response, got {other:?}"),
    }

    match retry_rx.recv().await.expect("replayed response") {
        ServerEvent::CommSpawnResponse { id, new_session_id, .. } => {
            assert_eq!(id, 2);
            assert_eq!(new_session_id, "child-1");
        }
        other => panic!("expected spawn replay, got {other:?}"),
    }
}

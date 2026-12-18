use super::*;
use crate::storage::lock_test_env;
#[cfg(unix)]
use crate::transport::Listener;
use std::ffi::OsString;

#[cfg(unix)]
#[tokio::test]
async fn cleanup_stale_preserves_live_socket_paths() {
    let _guard = lock_test_env();
    let temp_home = tempfile::tempdir().expect("temp home");
    let prev_home: Option<OsString> = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", temp_home.path());

    let temp_runtime = tempfile::tempdir().expect("temp runtime");
    let socket = temp_runtime.path().join("horon-agent.sock");
    let debug_socket = temp_runtime.path().join("horon-agent-debug.sock");
    let _listener = Listener::bind(&socket).expect("bind live socket");
    let _debug_listener = Listener::bind(&debug_socket).expect("bind live debug socket");
    let dead_pid = {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn short-lived child");
        let pid = child.id();
        let _ = child.wait().expect("wait for short-lived child");
        pid
    };

    let mut registry = ServerRegistry::default();
    registry.register(ServerInfo {
        id: "server_old_1".to_string(),
        name: "old".to_string(),
        icon: "🪦".to_string(),
        socket: socket.clone(),
        debug_socket: debug_socket.clone(),
        git_hash: "deadbeef".to_string(),
        version: "v0.0.0".to_string(),
        pid: dead_pid,
        started_at: "2026-01-01T00:00:00Z".to_string(),
        sessions: Vec::new(),
    });

    let removed = registry.cleanup_stale().await.expect("cleanup stale");
    assert_eq!(removed, vec!["old".to_string()]);
    assert!(
        socket.exists(),
        "cleanup_stale must not unlink a live server socket path"
    );
    assert!(
        debug_socket.exists(),
        "cleanup_stale must not unlink a live debug socket path"
    );

    if let Some(prev_home) = prev_home {
        crate::env::set_var("HORON_HOME", prev_home);
    } else {
        crate::env::remove_var("HORON_HOME");
    }
}

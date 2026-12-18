#![cfg_attr(test, allow(clippy::await_holding_lock))]

use super::cleanup_socket_pair;
#[cfg(unix)]
use super::reap_stale_socket_if_dead;
use super::socket::sibling_socket_path;
#[cfg(unix)]
use super::socket::{daemon_lock_path_for, try_acquire_daemon_lock};
#[test]
fn sibling_socket_path_roundtrip() {
    let main = std::path::PathBuf::from("/tmp/horon-agent.sock");
    let debug = std::path::PathBuf::from("/tmp/horon-agent-debug.sock");

    assert_eq!(sibling_socket_path(&main), Some(debug.clone()));
    assert_eq!(sibling_socket_path(&debug), Some(main));
}

#[test]
fn cleanup_socket_pair_removes_main_and_debug_files() {
    let stamp = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let dir = std::env::temp_dir();
    let main = dir.join(format!("horon-agent-test-{}.sock", stamp));
    let debug = dir.join(format!("horon-agent-test-{}-debug.sock", stamp));

    std::fs::write(&main, b"").expect("create main socket placeholder");
    std::fs::write(&debug, b"").expect("create debug socket placeholder");

    cleanup_socket_pair(&main);

    assert!(!main.exists(), "main socket file should be removed");
    assert!(!debug.exists(), "debug socket file should be removed");
}

#[cfg(unix)]
#[test]
fn daemon_lock_serializes_server_processes() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
    crate::env::set_var("HORON_AGENT_RUNTIME_DIR", temp.path());

    let lock_path = daemon_lock_path_for(&temp.path().join("horon-agent.sock"));
    let first = try_acquire_daemon_lock(&lock_path)
        .expect("acquire first daemon lock")
        .expect("first daemon lock should succeed");
    let second = try_acquire_daemon_lock(&lock_path).expect("acquire second daemon lock");
    assert!(second.is_none(), "second daemon lock should fail");
    drop(first);

    let third = try_acquire_daemon_lock(&lock_path)
        .expect("acquire third daemon lock")
        .expect("third daemon lock should succeed after release");
    drop(third);

    if let Some(prev_runtime) = prev_runtime {
        crate::env::set_var("HORON_AGENT_RUNTIME_DIR", prev_runtime);
    } else {
        crate::env::remove_var("HORON_AGENT_RUNTIME_DIR");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn reap_stale_socket_removes_dead_socket_pair_and_lock() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let prev_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
    crate::env::set_var("HORON_AGENT_RUNTIME_DIR", temp.path());

    let socket = temp.path().join("horon-agent.sock");
    let debug = temp.path().join("horon-agent-debug.sock");
    let lock = daemon_lock_path_for(&socket);

    // Simulate the post-upgrade/crash state: socket + debug + lock files left
    // behind, but no process is listening on the socket.
    std::fs::write(&socket, b"").expect("write stale socket");
    std::fs::write(&debug, b"").expect("write stale debug socket");
    std::fs::write(&lock, b"").expect("write stale lock");

    let reaped = reap_stale_socket_if_dead(&socket).await;
    assert!(reaped, "a dead socket with no listener should be reaped");
    assert!(!socket.exists(), "stale socket should be removed");
    assert!(!debug.exists(), "stale debug socket should be removed");
    assert!(!lock.exists(), "stale daemon lock should be removed");

    if let Some(prev_runtime) = prev_runtime {
        crate::env::set_var("HORON_AGENT_RUNTIME_DIR", prev_runtime);
    } else {
        crate::env::remove_var("HORON_AGENT_RUNTIME_DIR");
    }
}

//! Observing whether a local daemon and API bridge are dead or mid-handoff.
//!
//! A reconnect loop normally waits out a daemon reload before spawning a fresh
//! runtime so it does not race an exec'ing process for the socket. When both
//! the daemon and bridge died (or left stale socket files behind), neither
//! listens, neither holds its instance lock, and no reload marker is active:
//! observing that lets clients relaunch promptly instead of stalling for the
//! entire reload window.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::launch::socket_accepts;

/// Reload markers older than this are treated as stale, matching the reconnect
/// reload window.
const RELOAD_MAX_AGE: Duration = Duration::from_secs(30);

/// Grace for a freshly written marker that fails JSON parsing mid-update.
const UNREADABLE_MARKER_GRACE: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct ReloadMarker {
    phase: String,
    #[serde(default)]
    pid: u32,
}

/// Whether the local runtime is observably dead rather than alive or
/// mid-reload/handover.
///
/// Returns `false` whenever an active daemon reload is in progress, either
/// instance lock is held while its socket is still coming up, or the endpoint
/// is already listening and healthy.
pub fn local_runtime_dead(api_socket: Option<&Path>) -> bool {
    let runtime_dir = horon_agent_harness_api::runtime_dir();
    if reload_handoff_active(&runtime_dir.join("horon-agent.reload"), RELOAD_MAX_AGE) {
        return false;
    }

    let api = api_socket
        .map(Path::to_path_buf)
        .unwrap_or_else(horon_agent_harness_api::api_socket_path);
    let daemon = std::env::var_os("HORON_AGENT_SOCKET")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| runtime_dir.join("horon-agent.sock"));
    let paired_shared = api_socket.is_none() && std::env::var_os("HORON_AGENT_API_SOCKET").is_none();

    let api_live = socket_accepts(&api);
    let bridge_lock = horon_agent_platform::ipc::instance_lock_is_held(&api.with_extension("lock"));
    if !api_live && bridge_lock {
        return false;
    }

    let daemon_live = socket_accepts(&daemon);
    let daemon_lock = horon_agent_platform::ipc::daemon_lock_file_is_used()
        && horon_agent_platform::ipc::instance_lock_is_held(&daemon_lock_path(&daemon, &runtime_dir));
    if !daemon_live && daemon_lock {
        return false;
    }

    let api_dead = !api_live;
    let daemon_dead = !daemon_live;
    if paired_shared {
        api_dead || daemon_dead
    } else {
        api_dead
    }
}

fn resolved_socket_identity(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    };
    match (absolute.parent(), absolute.file_name()) {
        (Some(parent), Some(file_name)) => match std::fs::canonicalize(parent) {
            Ok(canonical_parent) => canonical_parent.join(file_name),
            Err(_) => absolute,
        },
        _ => absolute,
    }
}

fn daemon_lock_path(daemon: &Path, runtime_dir: &Path) -> PathBuf {
    let shared = runtime_dir.join("horon-agent.sock");
    if resolved_socket_identity(daemon) == resolved_socket_identity(&shared) {
        return runtime_dir.join("horon-agent-daemon.lock");
    }
    let resolved = resolved_socket_identity(daemon);
    let filename = resolved
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("horon-agent.sock");
    resolved.with_file_name(format!("{filename}.daemon.lock"))
}

fn reload_handoff_active(marker_path: &Path, max_age: Duration) -> bool {
    let Ok(bytes) = std::fs::read(marker_path) else {
        return false;
    };
    let age = match std::fs::metadata(marker_path).and_then(|meta| meta.modified()) {
        Ok(modified) => match modified.elapsed() {
            Ok(elapsed) => elapsed,
            Err(_) => Duration::ZERO,
        },
        Err(_) => return false,
    };
    if age > max_age {
        return false;
    }
    let Ok(marker) = serde_json::from_slice::<ReloadMarker>(&bytes) else {
        return age <= UNREADABLE_MARKER_GRACE;
    };
    // `socket_ready` is written only after the reloaded daemon has already
    // bound its socket and stays on disk afterward; treating it as an active
    // handoff would stall recovery for 30s if the daemon and bridge die shortly
    // after a reload. Only an in-flight `starting` reload owned by a live PID
    // suppresses relaunch.
    marker.phase == "starting" && marker.pid != 0 && horon_agent_platform::is_process_running(marker.pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ScopedEnv {
        saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    impl ScopedEnv {
        fn set(pairs: &[(&'static str, Option<&Path>)]) -> Self {
            let mut saved = Vec::with_capacity(pairs.len());
            for &(key, value) in pairs {
                saved.push((key, std::env::var_os(key)));
                match value {
                    Some(path) => unsafe { std::env::set_var(key, path) },
                    None => unsafe { std::env::remove_var(key) },
                }
            }
            Self { saved }
        }
    }

    impl Drop for ScopedEnv {
        fn drop(&mut self) {
            for (key, value) in self.saved.drain(..) {
                match value {
                    Some(previous) => unsafe { std::env::set_var(key, previous) },
                    None => unsafe { std::env::remove_var(key) },
                }
            }
        }
    }

    #[test]
    fn dead_sockets_report_dead_while_active_reload_and_held_locks_preserve_wait() {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = tempfile::tempdir().expect("tempdir");
        let run_dir = temp.path();
        let _env = ScopedEnv::set(&[
            ("HORON_AGENT_RUNTIME_DIR", Some(run_dir)),
            ("HORON_AGENT_API_SOCKET", None),
            ("HORON_AGENT_SOCKET", None),
        ]);

        // 1. Neither socket listening, no locks, no reload marker -> dead.
        assert!(local_runtime_dead(None));

        // 2. Stale non-listening socket files on disk -> still dead.
        std::fs::write(run_dir.join("horon-agent-api.sock"), b"").expect("stale api file");
        std::fs::write(run_dir.join("horon-agent.sock"), b"").expect("stale daemon file");
        assert!(local_runtime_dead(None));

        // 3. Active reload marker owned by a live PID -> NOT dead (preserve reload window).
        let marker_path = run_dir.join("horon-agent.reload");
        let live_marker = serde_json::json!({
            "phase": "starting",
            "pid": std::process::id(),
        });
        std::fs::write(&marker_path, live_marker.to_string()).expect("write live reload marker");
        assert!(!local_runtime_dead(None));

        // 4. Leftover socket_ready reload marker after a completed reload must
        // NOT mask a subsequent daemon+bridge death (the marker stays on disk).
        let ready_marker = serde_json::json!({
            "phase": "socket_ready",
            "pid": std::process::id(),
        });
        std::fs::write(&marker_path, ready_marker.to_string()).expect("write ready reload marker");
        assert!(local_runtime_dead(None));

        // 5. Failed reload marker -> dead again (safe to relaunch immediately).
        let failed_marker = serde_json::json!({
            "phase": "failed",
            "pid": std::process::id(),
        });
        std::fs::write(&marker_path, failed_marker.to_string()).expect("write failed reload marker");
        assert!(local_runtime_dead(None));
        std::fs::remove_file(&marker_path).expect("remove marker");

        // 6. Held bridge lock while bridge socket is not accepting -> NOT dead (handover).
        let bridge_lock = horon_agent_platform::ipc::lock_instance_file(&run_dir.join("horon-agent-api.lock"))
            .expect("lock bridge")
            .expect("acquired bridge lock");
        assert!(!local_runtime_dead(None));
        drop(bridge_lock);
        assert!(local_runtime_dead(None));

        // 7. Held daemon lock while daemon socket is not accepting -> NOT dead
        // (including when HORON_AGENT_SOCKET spells the shared socket via an
        // equivalent parent path such as a `..` segment or symlink).
        if horon_agent_platform::ipc::daemon_lock_file_is_used() {
            let sub = run_dir.join("sub");
            std::fs::create_dir_all(&sub).expect("create sub");
            let aliased_socket = sub.join("..").join("horon-agent.sock");
            let _alias_env = ScopedEnv::set(&[("HORON_AGENT_SOCKET", Some(&aliased_socket))]);
            let daemon_lock = horon_agent_platform::ipc::lock_instance_file(&run_dir.join("horon-agent-daemon.lock"))
                .expect("lock daemon")
                .expect("acquired daemon lock");
            assert!(!local_runtime_dead(None));
            drop(daemon_lock);
            assert!(local_runtime_dead(None));
        }
    }
}

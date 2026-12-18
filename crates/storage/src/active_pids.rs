//! Session process-ownership markers under the historical `~/.horon/active_pids` name.
//!
//! “Active” means a process owns the session, not that a window is open, a client
//! is connected, or a model is generating. In server mode, the owning PID is the
//! daemon's PID and can be shared by many sessions, including disconnected ones.
//! Markers can outlive their owner, so consumers needing live sessions must check
//! PID liveness (as [`session_presence`] does).
//!
//! This is pure filesystem state keyed by session ID, used to discover session
//! ownership (and to map a PID back to one of its sessions). It
//! lives in the storage crate because it only needs [`horon_agent_dir`] and is a
//! low-level concern shared by session management, dictation, and crash
//! recovery, none of which should pull the full `session` module into scope.

use crate::horon_agent_dir;
use std::path::PathBuf;

/// Directory holding one ownership marker per session ID (`~/.horon/active_pids`).
/// Each file contains the owning process PID, not a client/window PID in server mode.
pub fn active_pids_dir() -> Option<PathBuf> {
    horon_agent_dir().ok().map(|d| d.join("active_pids"))
}

/// Directory holding per-session "currently streaming" markers. A marker file
/// exists only while a session is actively generating a model response. The
/// file content is the owning process PID so stale markers (from crashed
/// processes) can be detected and ignored.
pub fn streaming_pids_dir() -> Option<std::path::PathBuf> {
    horon_agent_dir().ok().map(|d| d.join("streaming_pids"))
}

/// Directory holding markers for internal sessions (debug/test sessions and
/// spawned children such as swarm workers). These sessions keep their normal
/// active-pid lifecycle markers, but presence UIs like the menu bar indicator
/// only want to show top-level sessions the user opened directly, so internal
/// ones are flagged here and filtered out of user-facing counts (issue #508).
pub fn internal_pids_dir() -> Option<std::path::PathBuf> {
    horon_agent_dir().ok().map(|d| d.join("internal_pids"))
}

/// Flag (or unflag) `session_id` as an internal session for presence UIs.
pub fn set_session_internal(session_id: &str, internal: bool) {
    let Some(dir) = internal_pids_dir() else {
        return;
    };
    if internal {
        let _ = crate::ensure_dir(&dir);
        let _ = horon_agent_platform::fs::write_owner_only(&dir.join(session_id), b"");
    } else {
        let _ = std::fs::remove_file(dir.join(session_id));
    }
}

/// Whether `session_id` is flagged as an internal session.
pub fn session_is_internal(session_id: &str) -> bool {
    internal_pids_dir().is_some_and(|dir| dir.join(session_id).exists())
}

/// Record that `session_id` is owned by process `pid`.
pub fn register_active_pid(session_id: &str, pid: u32) {
    if let Some(dir) = active_pids_dir() {
        let _ = crate::ensure_dir(&dir);
        let _ = horon_agent_platform::fs::write_owner_only(&dir.join(session_id), pid.to_string().as_bytes());
    }
}

/// Remove the active-PID record for `session_id`, if present.
pub fn unregister_active_pid(session_id: &str) {
    if let Some(dir) = active_pids_dir() {
        let _ = std::fs::remove_file(dir.join(session_id));
    }
    // A closed session is never streaming, and its internal flag is moot.
    unmark_streaming(session_id);
    set_session_internal(session_id, false);
}

/// Remove every active-PID marker owned by `pid`, returning
/// `(removed, failed)`.
///
/// Used at server startup after an exec-based reload. `exec` preserves the
/// daemon PID, so markers written by the previous process image still look live
/// to [`session_presence`]'s liveness check, yet the fresh image owns no
/// sessions until clients reconnect and re-register via `mark_active`. Reaping
/// them here keeps presence counts honest. Crash-restart is unaffected: a
/// genuinely new process has a different PID, so its markers are left for crash
/// recovery.
///
/// `failed` is non-zero when a marker could not be unlinked.
pub fn prune_active_pids_owned_by(pid: u32) -> (usize, usize) {
    let Some(dir) = active_pids_dir() else {
        return (0, 0);
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return (0, 0);
    };

    let owned: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|raw| raw.trim().parse::<u32>().ok())
                == Some(pid)
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();

    let mut removed = 0;
    let mut failed = 0;
    for session_id in &owned {
        unregister_active_pid(session_id);
        // `unregister_active_pid` discards filesystem errors, so confirm the
        // marker is actually gone. A failed unlink leaves it live; count it as
        // failed rather than reporting a prune that did not happen.
        if dir.join(session_id).exists() {
            failed += 1;
        } else {
            removed += 1;
        }
    }
    (removed, failed)
}

/// Reap markers that claim `pid` but predate `before`, returning
/// `(removed, failed)`.
///
/// After an exec-based reload the daemon PID is preserved, so markers written by
/// the previous process image still name a live PID and `process_is_running`
/// cannot tell them apart from markers this process owns right now. Comparing the
/// marker's mtime against the instant this process started does tell them apart:
/// a marker written after that instant was written by this image.
///
/// [`prune_active_pids_owned_by`] removes every marker claiming `pid`, which is
/// only safe while the process owns no sessions yet. This variant is safe from a
/// background thread, where a client may already have registered a marker.
pub fn prune_active_pids_owned_by_before(pid: u32, before: std::time::SystemTime) -> (usize, usize) {
    let Some(dir) = active_pids_dir() else {
        return (0, 0);
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return (0, 0);
    };

    let mut removed = 0;
    let mut failed = 0;
    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        let claims_pid = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| raw.trim().parse::<u32>().ok())
            == Some(pid);
        if !claims_pid {
            continue;
        }
        let predates = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .is_some_and(|modified| modified < before);
        if !predates {
            continue;
        }

        let session_id = entry.file_name().to_string_lossy().into_owned();
        unregister_active_pid(&session_id);
        if dir.join(&session_id).exists() {
            failed += 1;
        } else {
            removed += 1;
        }
    }
    (removed, failed)
}

/// Remove ownership markers whose owning process is gone and whose marker is
/// older than `min_age`, returning `(removed, failed)`.
///
/// Markers outlive their owner whenever a process dies without running its
/// shutdown path (a crash, a `SIGKILL`, a closed laptop lid). Nothing removed
/// them: [`prune_active_pids_owned_by`] only reclaims markers that name the
/// *current* process, so a long-lived machine accumulates one dead marker per
/// session ever run. That registry is then read in full by [`session_presence`]
/// (the menu bar polls it every second) and by
/// [`active_session_ids`] consumers, so its size sets their cost.
///
/// `min_age` keeps crash recovery intact: a marker for a session that died
/// minutes ago still names its owner, and the restart-snapshot path can still
/// attribute it. Only markers past the caller's recovery window are reaped.
///
/// A marker whose contents do not parse is left alone and counted as `failed`:
/// its owner is unknown, so it cannot be proven dead.
pub fn prune_dead_owner_markers(now: std::time::SystemTime, min_age: std::time::Duration) -> (usize, usize) {
    let Some(dir) = active_pids_dir() else {
        return (0, 0);
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return (0, 0);
    };

    let mut removed = 0;
    let mut failed = 0;
    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        let Some(pid) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| raw.trim().parse::<u32>().ok())
        else {
            // Unreadable or unparsable: the owner is unknown, so the marker is
            // preserved rather than guessed dead.
            failed += 1;
            continue;
        };
        if process_is_running(pid) {
            continue;
        }
        let old_enough = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= min_age);
        if !old_enough {
            continue;
        }

        let session_id = entry.file_name().to_string_lossy().into_owned();
        unregister_active_pid(&session_id);
        // `unregister_active_pid` discards filesystem errors, so confirm the
        // marker is actually gone before reporting a removal.
        if dir.join(&session_id).exists() {
            failed += 1;
        } else {
            removed += 1;
        }
    }
    (removed, failed)
}

/// Mark a session as actively streaming a model response.
pub fn mark_streaming(session_id: &str) {
    if let Some(dir) = streaming_pids_dir() {
        let _ = crate::ensure_dir(&dir);
        let _ = horon_agent_platform::fs::write_owner_only(
            &dir.join(session_id),
            std::process::id().to_string().as_bytes(),
        );
    }
}

/// Clear the streaming marker for a session (turn finished or interrupted).
pub fn unmark_streaming(session_id: &str) {
    if let Some(dir) = streaming_pids_dir() {
        let _ = std::fs::remove_file(dir.join(session_id));
    }
}

/// Session IDs whose streaming marker names a live process, i.e. every session
/// some horon-agent process (normally the shared daemon) is running a turn for right
/// now. Cheaper than [`session_presence`]: it reads only the handful of
/// streaming markers, never the whole active-PID registry, so clients such as
/// the desktop sidebar can poll it every second for sessions they have not
/// attached to.
pub fn streaming_session_ids() -> Vec<String> {
    let Some(dir) = streaming_pids_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|raw| raw.trim().parse::<u32>().ok())
                .is_some_and(process_is_running)
        })
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect()
}

/// RAII guard that marks a session as streaming for its lifetime and clears the
/// marker on drop. This guarantees the marker is cleared on every exit path
/// (normal return, `?` propagation, interrupt, or panic) so the menu bar count
/// never gets stuck showing a phantom streaming session.
pub struct StreamingGuard {
    session_id: String,
}

impl StreamingGuard {
    pub fn new(session_id: impl Into<String>) -> Self {
        let session_id = session_id.into();
        mark_streaming(&session_id);
        Self { session_id }
    }
}

impl Drop for StreamingGuard {
    fn drop(&mut self) {
        unmark_streaming(&self.session_id);
    }
}

/// Find one session ID registered to the given process ID, without a liveness check.
/// A daemon may own multiple sessions, so the returned session is not necessarily
/// connected to a client or focused in a window.
pub fn find_active_session_id_by_pid(pid: u32) -> Option<String> {
    let dir = active_pids_dir()?;
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let session_id = entry.file_name().to_string_lossy().to_string();
        let stored = std::fs::read_to_string(entry.path()).ok()?;
        if stored.trim().parse::<u32>().ok()? == pid {
            return Some(session_id);
        }
    }
    None
}

/// List session IDs with ownership markers in `~/.horon/active_pids`.
/// Does not check PID liveness or whether a client/window is connected.
pub fn active_session_ids() -> Vec<String> {
    let Some(dir) = active_pids_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };

    entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect()
}

fn process_is_running(pid: u32) -> bool {
    // Pid zero names no process; the platform probe would answer about the
    // caller's own group.
    if pid == 0 {
        return false;
    }
    horon_agent_platform::is_process_running(pid)
}

/// Live snapshot of how many horon-agent sessions are running, and how many of those
/// are actively streaming a model response right now. Used by the menu bar
/// indicator (`horon-agent menubar`) and any other presence UI.
/// These are process-owned session counts, not open-window or connected-client counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionCounts {
    /// Number of live sessions (registered PID is still running).
    pub total: usize,
    /// Number of live sessions currently streaming a model response.
    pub streaming: usize,
}

/// Live presence info for one running session, derived from the active-pid
/// registry and the streaming markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPresence {
    /// Session ID, e.g. `session_fox_1234567890_deadbeef`.
    pub session_id: String,
    /// PID of the process that owns the session.
    pub pid: u32,
    /// Whether the session is actively streaming a model response right now.
    pub streaming: bool,
    /// When the current streaming turn started (streaming marker mtime), if
    /// the session is streaming. Lets presence UIs show "working for 2m".
    pub streaming_since: Option<std::time::SystemTime>,
    /// Whether this is an internal session (debug/test or a spawned child
    /// such as a swarm worker) that user-facing presence UIs should hide.
    pub internal: bool,
}

/// Snapshot per-session presence by scanning the active-pid registry and
/// streaming markers, skipping any entries whose owning process is no longer
/// alive. This is a cheap O(n) scan over a handful of tiny files; used by the
/// menu bar indicator and other presence UI.
/// A live owner does not imply a connected client or an open window.
pub fn session_presence() -> Vec<SessionPresence> {
    let Some(active_dir) = active_pids_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&active_dir) else {
        return Vec::new();
    };

    let streaming_dir = streaming_pids_dir();
    let internal_dir = internal_pids_dir();
    let mut sessions = Vec::new();

    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        let session_id = entry.file_name().to_string_lossy().to_string();
        let Some(pid) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| raw.trim().parse::<u32>().ok())
        else {
            continue;
        };
        if !process_is_running(pid) {
            continue;
        }

        let marker_path = streaming_dir.as_ref().map(|dir| dir.join(&session_id));
        let streaming = marker_path.as_ref().is_some_and(|marker| {
            std::fs::read_to_string(marker)
                .ok()
                .and_then(|raw| raw.trim().parse::<u32>().ok())
                .is_some_and(process_is_running)
        });
        let streaming_since = if streaming {
            marker_path
                .as_ref()
                .and_then(|marker| std::fs::metadata(marker).ok())
                .and_then(|meta| meta.modified().ok())
        } else {
            None
        };

        sessions.push(SessionPresence {
            internal: internal_dir.as_ref().is_some_and(|dir| dir.join(&session_id).exists()),
            session_id,
            pid,
            streaming,
            streaming_since,
        });
    }

    sessions
}

/// Compute the current session counts from [`session_presence`].
pub fn session_counts() -> SessionCounts {
    let sessions = session_presence();
    SessionCounts {
        total: sessions.len(),
        streaming: sessions.iter().filter(|s| s.streaming).count(),
    }
}

/// [`session_presence`] filtered to sessions the user opened directly,
/// excluding internal debug/test sessions and spawned children such as swarm
/// workers (issue #508). Used by the menu bar indicator.
pub fn user_session_presence() -> Vec<SessionPresence> {
    session_presence().into_iter().filter(|s| !s.internal).collect()
}

/// Session counts over [`user_session_presence`] only.
pub fn user_session_counts() -> SessionCounts {
    let sessions = user_session_presence();
    SessionCounts {
        total: sessions.len(),
        streaming: sessions.iter().filter(|s| s.streaming).count(),
    }
}

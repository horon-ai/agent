//! Update the shared daemon only after the last client and all work leave.
//! The reload listener owns the wait, so an explicit immediate reload stays
//! available and a second update simply selects the latest installed target.

use super::SwarmMember;
use crate::background::BackgroundTaskManager;
use crate::protocol::ServerEvent;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::{Notify, RwLock, mpsc};
use tokio::time::Instant;

pub(super) const CAPABILITY: &str = "idle_reload_v1";
const SETTLE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(500);

/// Like the immediate reload channel, this targets the process that will exec.
/// A single pending permit is enough, even when several installers finish.
pub(super) static UPDATE: Notify = Notify::const_new();

pub(super) fn request(id: u64, force: bool, requester: &mpsc::UnboundedSender<ServerEvent>) {
    let (step, message) = if force || super::server_has_newer_binary() {
        UPDATE.notify_one();
        (
            "deferred",
            "The server will switch versions after all clients disconnect and background work finishes.",
        )
    } else {
        ("skip", "Server already running the newest binary. No reload needed.")
    };
    let progress = requester.send(ServerEvent::ReloadProgress {
        step: step.into(),
        message: message.into(),
        success: Some(true),
        output: None,
    });
    let done = requester.send(ServerEvent::Done { id });
    if progress.is_err() || done.is_err() {
        crate::logging::info(&format!("Reload requester {id} left before the reply"));
    }
}

/// Client admission takes the count's write lock before starting a handler.
/// Unattended agents and local jobs also register under write locks. Keep
/// these read guards through exec to close the gap after the final check.
/// Never wait on a lock while holding another one. Contention counts as busy.
pub(super) fn try_idle<'a, T: Send + Sync>(
    clients: &'a RwLock<usize>,
    sessions: &'a RwLock<HashMap<String, T>>,
    members: &'a RwLock<HashMap<String, SwarmMember>>,
    jobs: &'a BackgroundTaskManager,
    ambient_work: &'a RwLock<()>,
) -> Option<impl Send + 'a> {
    let Ok(clients) = clients.try_read() else {
        return None;
    };
    let Ok(sessions) = sessions.try_read() else {
        return None;
    };
    if !super::idle_monitor_should_start(*clients, !sessions.is_empty()) {
        return None;
    }
    let Ok(members) = members.try_read() else {
        return None;
    };
    if members.values().any(|member| member.status == "running") {
        return None;
    }
    let Ok(ambient) = ambient_work.try_write() else {
        return None;
    };
    Some((clients, sessions, members, ambient, jobs.try_idle_guard()?))
}

/// [`try_idle`] for a daemon that would exit. A waiting loop keeps it, because
/// only the daemon delivers it; a reload keeps the loop and need not wait.
pub(super) fn try_exit<'a, T: Send + Sync>(
    clients: &'a RwLock<usize>,
    sessions: &'a RwLock<HashMap<String, T>>,
    members: &'a RwLock<HashMap<String, SwarmMember>>,
    jobs: &'a BackgroundTaskManager,
    ambient_work: &'a RwLock<()>,
) -> Option<impl Send + 'a> {
    try_idle(clients, sessions, members, jobs, ambient_work)
        .filter(|_| !super::session_resources::loop_command::keeps_daemon())
}

/// No deadline. A busy daemon can keep serving the installed version for as
/// long as needed. Hold no locks while sleeping or waiting for a request.
pub(super) async fn wait_for_update<'a, T: Send + Sync>(
    update: &Notify,
    clients: &'a RwLock<usize>,
    sessions: &'a RwLock<HashMap<String, T>>,
    members: &'a RwLock<HashMap<String, SwarmMember>>,
    jobs: &'a BackgroundTaskManager,
    ambient_work: &'a RwLock<()>,
) -> impl Send + 'a {
    update.notified().await;
    let mut idle_since = None;
    loop {
        if let Some(guard) = try_idle(clients, sessions, members, jobs, ambient_work) {
            if idle_since.get_or_insert_with(Instant::now).elapsed() >= SETTLE {
                return guard;
            }
        } else {
            idle_since = None;
        }
        tokio::select! {
            _ = update.notified() => idle_since = None,
            _ = tokio::time::sleep(POLL) => {}
        }
    }
}

#[cfg(test)]
#[path = "reload_when_idle_tests.rs"]
mod tests;

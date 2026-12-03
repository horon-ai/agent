//! A reload that waits for every running turn to finish.
//!
//! An ordinary reload fires the shutdown signal of each session that is
//! generating, so the turn stops at its next checkpoint and resumes after the
//! exec. That keeps the conversation, but it still cuts the turn short. An
//! update has no reason to: the new binary is already on disk, and the old one
//! can keep serving until nothing is running. `horon update` therefore asks
//! for a reload `when_idle`, and the daemon answers at once, then waits here
//! until no session is running a turn and only then starts the reload.
//!
//! "Idle" has to hold for [`SETTLE`]: a queued message starts its turn a moment
//! after the previous one ends, and reloading in that gap would interrupt it.
//! If the daemon never becomes idle, the wait ends after [`MAX_WAIT`] and the
//! ordinary reload runs, which checkpoints the turns still running and resumes
//! them after the exec, so nothing is lost either way.

use super::SwarmMember;
use crate::protocol::ServerEvent;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{RwLock, mpsc};

/// How long no session may be running before the reload starts.
const SETTLE: Duration = Duration::from_secs(3);

/// How often the session table is read while waiting.
const POLL: Duration = Duration::from_millis(500);

/// The longest a deferred reload waits before it checkpoints what still runs.
const MAX_WAIT: Duration = Duration::from_secs(2 * 60 * 60);

/// Whether a deferred reload is already waiting, so a second update while one
/// waits does not schedule a second reload behind it.
static WAITING: AtomicBool = AtomicBool::new(false);

type Members = Arc<RwLock<HashMap<String, SwarmMember>>>;

struct WaitingGuard;

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        WAITING.store(false, Ordering::Release);
    }
}

/// Whether any session is running a turn right now.
async fn any_generating(members: &Members) -> bool {
    members.read().await.values().any(|member| member.status == "running")
}

/// The sessions that are running a turn right now, sorted.
async fn generating(members: &Members) -> Vec<String> {
    let members = members.read().await;
    let mut running: Vec<String> = members
        .iter()
        .filter(|(_, member)| member.status == "running")
        .map(|(id, _)| id.clone())
        .collect();
    running.sort();
    running
}

/// Wait until no session has been running for `settle`, or until `max_wait`
/// passes. Answers whether the daemon became idle.
async fn wait_until_idle(members: &Members, settle: Duration, poll: Duration, max_wait: Duration) -> bool {
    let deadline = Instant::now() + max_wait;
    let mut idle_since: Option<Instant> = None;
    loop {
        let now = Instant::now();
        if !any_generating(members).await {
            let since = *idle_since.get_or_insert(now);
            if now.duration_since(since) >= settle {
                return true;
            }
        } else {
            idle_since = None;
        }
        if now >= deadline {
            return false;
        }
        tokio::time::sleep(poll.min(deadline.saturating_duration_since(now))).await;
    }
}

/// Defer the reload when a session is running a turn.
///
/// Answers `false` when nothing is running, and the caller reloads at once as
/// before. Otherwise the requester hears a `deferred` progress line and `Done`,
/// and a task starts the reload once the daemon is idle.
pub(super) async fn defer_if_busy(id: u64, members: &Members, requester: &mpsc::UnboundedSender<ServerEvent>) -> bool {
    let running = generating(members).await;
    if running.is_empty() && !WAITING.load(Ordering::Acquire) {
        return false;
    }
    let scheduled = !WAITING.swap(true, Ordering::AcqRel);
    let message = if scheduled {
        format!(
            "{} session(s) are running a turn; the server reloads onto the new binary once they finish.",
            running.len()
        )
    } else {
        "A reload is already waiting for the running turns to finish.".to_string()
    };
    crate::logging::info(&format!(
        "handle_reload: deferring reload until idle (request={id}, scheduled={scheduled}, running={running:?})"
    ));
    // A requester that already left (an installer that does not wait for the
    // answer) changes nothing: the reload is scheduled either way.
    let progress = requester.send(ServerEvent::ReloadProgress {
        step: "deferred".to_string(),
        message,
        success: Some(true),
        output: None,
    });
    let done = requester.send(ServerEvent::Done { id });
    if progress.is_err() || done.is_err() {
        crate::logging::info(&format!(
            "handle_reload: requester of reload {id} left before the deferral was answered"
        ));
    }
    if scheduled {
        let guard = WaitingGuard;
        let members = Arc::clone(members);
        tokio::spawn(async move {
            let _guard = guard;
            let idle = wait_until_idle(&members, SETTLE, POLL, MAX_WAIT).await;
            if !idle {
                crate::logging::warn(&format!(
                    "handle_reload: sessions still running after {}s; reloading with checkpoint and resume",
                    MAX_WAIT.as_secs()
                ));
            }
            super::client_session::start_reload(None, &members, None).await;
        });
    }
    true
}

#[cfg(test)]
#[path = "reload_when_idle_tests.rs"]
mod tests;

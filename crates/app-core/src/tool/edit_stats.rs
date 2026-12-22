//! Account at successful filesystem mutation boundaries, never tool previews.
//!
//! The counter is a statistic, so a tool does not wait until the disk confirmed
//! it: a blocking task writes it after the tool answered, and the edits of the
//! next moment share that write. Only a session's first count is awaited, because
//! it starts from the lines its transcript already shows, and the result of the
//! very edit being counted must not be among them.
use super::ToolContext;
use horon_agent_harness_api::SessionEditStats;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// One counter: the sessions folder and the session.
type Counter = (PathBuf, String);

/// Counts no task has taken yet, and whether a task is writing.
struct Pending {
    counts: Vec<(Counter, SessionEditStats)>,
    writing: bool,
    /// How many callers of [`settle`] are waiting for the task.
    awaited: usize,
}

static PENDING: Mutex<Pending> = Mutex::new(Pending {
    counts: Vec::new(),
    writing: false,
    awaited: 0,
});
/// Signals a change of `writing` or `awaited`.
static CHANGED: Condvar = Condvar::new();

/// How long a count waits for others to share its write.
///
/// Its flush runs on the disk that the commit of the next call waits for, so
/// edits in quick succession are counted once they are through.
const SHARED_WRITE: Duration = Duration::from_millis(100);

/// How long a closing session waits for its last counts.
const SETTLE_LIMIT: Duration = Duration::from_secs(3);

fn pending() -> MutexGuard<'static, Pending> {
    PENDING.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn changed_lines(old: &str, new: &str, approximate: bool) -> SessionEditStats {
    let mut stats = SessionEditStats::default();
    if old != new {
        stats = super::file_diff::count_lines(&super::file_diff::line_diff(old, new));
    }
    stats.approximate = approximate;
    stats
}

pub(super) async fn record_counts(ctx: &ToolContext, stats: SessionEditStats) {
    crate::otel::lines_changed(stats.added, stats.removed);
    if super::session_is_memory_only(&ctx.session_id) {
        return;
    }
    let sessions = match crate::storage::horon_agent_dir() {
        Ok(home) => home.join("sessions"),
        Err(error) => return warn(&error),
    };
    let id = ctx.session_id.clone();
    if !horon_agent_harness_api::has_session_edit_stats(&sessions, &id) {
        let first = tokio::task::spawn_blocking(move || write(&(sessions, id), stats));
        if let Err(error) = first.await {
            warn(&error);
        }
        return;
    }
    let task = {
        let mut pending = pending();
        let counter = (sessions, id);
        match pending.counts.iter_mut().find(|(waiting, _)| *waiting == counter) {
            Some((_, waiting)) => {
                waiting.added = waiting.added.saturating_add(stats.added);
                waiting.removed = waiting.removed.saturating_add(stats.removed);
                waiting.approximate |= stats.approximate;
            }
            None => pending.counts.push((counter, stats)),
        }
        if std::mem::replace(&mut pending.writing, true) {
            return;
        }
        Task
    };
    // Nobody waits for it but `settle`.
    drop(tokio::task::spawn_blocking(move || write_pending(task)));
}

pub(super) async fn record(ctx: &ToolContext, old: &str, new: &str, approximate: bool) {
    if super::session_is_memory_only(&ctx.session_id) && !crate::otel::is_on() {
        return;
    }
    record_counts(ctx, changed_lines(old, new, approximate)).await;
}

/// Wait until every recorded count is written, so a process that exits right
/// after an edit does not lose it.
pub(crate) fn settle() {
    let mut pending = pending();
    if !pending.writing {
        return;
    }
    pending.awaited += 1;
    CHANGED.notify_all();
    let (mut pending, waited) = CHANGED
        .wait_timeout_while(pending, SETTLE_LIMIT, |pending| pending.writing)
        .unwrap_or_else(PoisonError::into_inner);
    pending.awaited -= 1;
    drop(pending);
    if waited.timed_out() {
        crate::logging::warn("Session edit counts are still being written; the last edits may be missing from them");
    }
}

/// Clears `writing` when the task ends in any way, also when its runtime shut
/// down before it ran. What it left is written by the next task.
struct Task;

impl Drop for Task {
    fn drop(&mut self) {
        pending().writing = false;
        CHANGED.notify_all();
    }
}

fn write_pending(task: Task) {
    loop {
        let counts = {
            let mut pending = pending();
            if pending.counts.is_empty() {
                // Decided under the lock, so a count recorded after this line
                // starts its own task.
                pending.writing = false;
                CHANGED.notify_all();
                std::mem::forget(task);
                return;
            }
            let (mut pending, _) = CHANGED
                .wait_timeout_while(pending, SHARED_WRITE, |pending| pending.awaited == 0)
                .unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut pending.counts)
        };
        for (counter, stats) in counts {
            write(&counter, stats);
        }
    }
}

fn write((sessions, id): &Counter, stats: SessionEditStats) {
    if let Err(error) = horon_agent_harness_api::record_session_edit(sessions, id, stats) {
        warn(&error);
    }
}

fn warn(error: &dyn std::fmt::Display) {
    crate::logging::warn(&format!("Could not persist session edit counts: {error}"));
}

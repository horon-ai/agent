//! Account at successful filesystem mutation boundaries, never tool previews.
//!
//! The counter is a statistic, so a tool does not wait until the disk confirmed
//! it: a blocking task writes it once the tool calls pause, and the edits until
//! then share that write. For a session's first count, only the prior
//! transcript baseline is captured before returning (so the result of the edit
//! being counted is not among those lines); the sidecar write and flush still
//! run asynchronously with the rest.
use super::ToolContext;
use horon_agent_harness_api::SessionEditStats;
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// One counter: the sessions folder and the session.
type Counter = (PathBuf, String);

/// Bounded in-memory index of counters whose baseline is already known, so
/// repeated edits in one session avoid probing the filesystem on every call.
const MAX_KNOWN_COUNTERS: usize = 512;

struct PendingEntry {
    counter: Counter,
    baseline: Option<SessionEditStats>,
    delta: SessionEditStats,
}

/// Counts no task has taken yet, and whether a task is writing.
struct Pending {
    counts: Vec<PendingEntry>,
    known: HashSet<Counter>,
    known_order: VecDeque<Counter>,
    writing: bool,
    /// How many callers of [`settle`] are waiting for the task.
    awaited: usize,
}

impl Pending {
    fn remember_known(&mut self, counter: Counter) {
        if self.known.insert(counter.clone()) {
            self.known_order.push_back(counter);
            while self.known_order.len() > MAX_KNOWN_COUNTERS {
                if let Some(oldest) = self.known_order.pop_front() {
                    self.known.remove(&oldest);
                }
            }
        }
    }
}

static PENDING: LazyLock<Mutex<Pending>> = LazyLock::new(|| {
    Mutex::new(Pending {
        counts: Vec::new(),
        known: HashSet::new(),
        known_order: VecDeque::new(),
        writing: false,
        awaited: 0,
    })
});
/// Signals a change of `writing` or `awaited`.
static CHANGED: Condvar = Condvar::new();

/// How long the tool calls must have paused before a count is written: its flush
/// would hold up the commit of a call that runs beside it.
const PAUSE: Duration = Duration::from_millis(100);

/// How long calls without a pause may put the write off.
const PAUSE_LIMIT: Duration = Duration::from_secs(2);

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
    let counter = (sessions, ctx.session_id.clone());
    let known = pending().known.contains(&counter);
    let baseline = if known || horon_agent_harness_api::has_session_edit_stats(&counter.0, &counter.1) {
        None
    } else {
        let (dir, id) = counter.clone();
        match tokio::task::spawn_blocking(move || horon_agent_harness_api::capture_session_edit_baseline(&dir, &id))
            .await
        {
            Ok(base) => Some(base),
            Err(error) => {
                warn(&error);
                None
            }
        }
    };
    let task = {
        let mut pending = pending();
        pending.remember_known(counter.clone());
        match pending.counts.iter_mut().find(|entry| entry.counter == counter) {
            Some(entry) => {
                if entry.baseline.is_none() {
                    entry.baseline = baseline;
                }
                entry.delta.added = entry.delta.added.saturating_add(stats.added);
                entry.delta.removed = entry.delta.removed.saturating_add(stats.removed);
                entry.delta.approximate |= stats.approximate;
            }
            None => pending.counts.push(PendingEntry {
                counter,
                baseline,
                delta: stats,
            }),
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

/// Wait until the calls pause, or somebody waits for the counts.
fn wait_for_pause(mut pending: MutexGuard<'static, Pending>) -> MutexGuard<'static, Pending> {
    let started = Instant::now();
    loop {
        let left = PAUSE
            .saturating_sub(super::inflight::quiet_for())
            .min(PAUSE_LIMIT.saturating_sub(started.elapsed()));
        if left.is_zero() || pending.awaited > 0 {
            return pending;
        }
        (pending, _) = CHANGED
            .wait_timeout(pending, left)
            .unwrap_or_else(PoisonError::into_inner);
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
            std::mem::take(&mut wait_for_pause(pending).counts)
        };
        for PendingEntry {
            counter,
            baseline,
            delta,
        } in counts
        {
            write(&counter, baseline, delta);
        }
    }
}

fn write((sessions, id): &Counter, baseline: Option<SessionEditStats>, stats: SessionEditStats) {
    if let Err(error) = horon_agent_harness_api::record_session_edit_with_baseline(sessions, id, baseline, stats) {
        warn(&error);
    }
}

fn warn(error: &dyn std::fmt::Display) {
    crate::logging::warn(&format!("Could not persist session edit counts: {error}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::ToolExecutionMode;

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn first_and_subsequent_edits_accumulate_after_settle() {
        let _lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("temp home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        struct Restore(Option<std::ffi::OsString>);
        impl Drop for Restore {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(value) => crate::env::set_var("HORON_HOME", value),
                    None => crate::env::remove_var("HORON_HOME"),
                }
            }
        }
        let _restore = Restore(previous);

        let ctx = ToolContext {
            session_id: "edit-stats-deferred-first".to_string(),
            message_id: "m1".to_string(),
            tool_call_id: "c1".to_string(),
            working_dir: Some(home.path().to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        };
        record(&ctx, "", "alpha\nbeta\n", false).await;
        record(&ctx, "alpha\nbeta\n", "alpha\ngamma\ndelta\n", false).await;
        settle();

        let sidecar = home
            .path()
            .join("sessions")
            .join("edit-stats")
            .join("edit-stats-deferred-first.json");
        let saved: SessionEditStats =
            serde_json::from_slice(&std::fs::read(&sidecar).expect("sidecar written")).expect("valid json");
        assert_eq!(saved.added, 4);
        assert_eq!(saved.removed, 1);
        assert!(!saved.approximate);
    }
}

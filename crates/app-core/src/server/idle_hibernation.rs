//! Periodic release of the derived caches of idle sessions.
//!
//! The daemon is the only runtime that keeps sessions resident between turns,
//! so it is the only one that can reclaim what an idle session is still holding.
//! The sweep is deliberately conservative: it touches memory only, never the
//! transcript, and a session that refuses one tick is retried only after a
//! whole idle window, not on every tick.
//!
//! Nothing here writes a session. A save that a migration lease would have
//! skipped cannot hide a lost original, because there is no save at all.

use super::{SessionAgents, SwarmMember};

/// The live roster this sweep reads only to see whether a session is busy.
pub(super) type SwarmMembers = Arc<RwLock<HashMap<String, SwarmMember>>>;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

/// Minimum cadence between hibernation sweeps when a session is close to its
/// threshold or a short threshold is configured.
const CHECK_INTERVAL: Duration = Duration::from_secs(10);

/// Longest sleep between sweeps when no session is close to hibernating yet.
/// Keeps config edits responsive within a minute without waking every 10s
/// during the default 30-minute idle window.
const MAX_CHECK_INTERVAL: Duration = Duration::from_secs(60);

struct IdleState {
    /// Start of the current idle window. Reset when a release is refused.
    since: Instant,
    /// The member status generation this window was opened for.
    last_status_change: Instant,
    /// Whether this window already released its caches.
    released: bool,
}

impl IdleState {
    /// The window opens at the session's last status change, not when the
    /// sweep first sees it, so a session restored or attached long after it
    /// went idle is released on the first tick past the threshold.
    fn new(last_status_change: Instant) -> Self {
        Self {
            since: last_status_change,
            last_status_change,
            released: false,
        }
    }

    fn busy(now: Instant, last_status_change: Instant) -> Self {
        Self {
            since: now,
            ..Self::new(last_status_change)
        }
    }

    fn observe_status(&mut self, last_status_change: Instant) {
        // Compare the actual generation rather than its age: a whole turn can
        // start and finish between two sweeps, even for thresholds below 10s.
        if self.last_status_change != last_status_change {
            self.since = last_status_change;
            self.last_status_change = last_status_change;
            self.released = false;
        }
    }

    fn remaining(
        &self,
        now: Instant,
        threshold: Duration,
        status_idle: Duration,
        activity_idle: Option<Duration>,
    ) -> Option<Duration> {
        if threshold.is_zero() || self.released {
            return None;
        }
        let mut effective_idle = now.saturating_duration_since(self.since).min(status_idle);
        if let Some(age) = activity_idle {
            effective_idle = effective_idle.min(age);
        }
        Some(threshold.saturating_sub(effective_idle))
    }

    fn due(&self, now: Instant, threshold: Duration, status_idle: Duration, activity_idle: Option<Duration>) -> bool {
        !threshold.is_zero()
            && !self.released
            && now.saturating_duration_since(self.since) >= threshold
            && status_idle >= threshold
            && activity_idle.is_none_or(|age| age >= threshold)
    }
}

/// Start the sweep. `threshold` is read from config on every tick so an edited
/// `[server] idle_hibernation_secs` applies without a restart.
pub(super) fn spawn(sessions: SessionAgents, members: SwarmMembers) {
    tokio::spawn(async move {
        let mut idle: HashMap<String, IdleState> = HashMap::new();
        let initial_threshold = Duration::from_secs(crate::config::config().server.idle_hibernation_secs);
        let mut next_wait = if initial_threshold.is_zero() {
            MAX_CHECK_INTERVAL
        } else {
            initial_threshold.clamp(CHECK_INTERVAL, MAX_CHECK_INTERVAL)
        };
        loop {
            tokio::time::sleep(next_wait).await;
            let threshold = Duration::from_secs(crate::config::config().server.idle_hibernation_secs);
            let (_, wait) = reclaim_idle_caches_with_delay(&sessions, &members, &mut idle, threshold).await;
            next_wait = wait;
        }
    });
}

/// One sweep. Returns how many sessions released their derived caches.
///
/// A contended session lock, roster lock or Agent lock is skipped rather than
/// awaited: the sweep must never queue in front of a turn.
#[cfg(test)]
async fn reclaim_idle_caches(
    sessions: &SessionAgents,
    members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    idle: &mut HashMap<String, IdleState>,
    threshold: Duration,
) -> usize {
    reclaim_idle_caches_with_delay(sessions, members, idle, threshold)
        .await
        .0
}

async fn reclaim_idle_caches_with_delay(
    sessions: &SessionAgents,
    members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    idle: &mut HashMap<String, IdleState>,
    threshold: Duration,
) -> (usize, Duration) {
    if threshold.is_zero() {
        idle.clear();
        return (0, MAX_CHECK_INTERVAL);
    }
    let default_wait = threshold.clamp(CHECK_INTERVAL, MAX_CHECK_INTERVAL);
    let Ok(sessions) = sessions.try_read() else {
        return (0, CHECK_INTERVAL);
    };
    let Ok(members) = members.try_read() else {
        return (0, CHECK_INTERVAL);
    };
    // A destroyed session must not leave its window behind for a reused id.
    idle.retain(|id, _| sessions.contains_key(id));
    let candidates: Vec<_> = sessions
        .iter()
        .map(|(id, agent)| {
            (
                id.clone(),
                Arc::clone(agent),
                members
                    .get(id)
                    .map(|member| (member.status == "running", member.last_status_change)),
            )
        })
        .collect();
    drop(members);
    drop(sessions);

    let mut releases = Vec::new();
    let mut released_writers = Vec::new();
    let mut before = None;
    let mut earliest_remaining: Option<Duration> = None;
    for (id, agent, member) in candidates {
        let Some((running, last_status_change)) = member else {
            idle.remove(&id);
            continue;
        };
        // A session seen mid-turn opens its window now, not at its last status
        // change, so it waits a whole threshold after the turn ends.
        if running || crate::turn_cancel_registry::has_active_turn(&id) {
            idle.insert(id, IdleState::busy(Instant::now(), last_status_change));
            continue;
        }
        // A briefly held lock says nothing about idleness: if this window has
        // already released its caches, keep `released = true` so lock contention
        // does not trigger repeated hibernation cycles on the same idle session.
        // Otherwise drop the window so the next sweep backdates it to the last
        // status change.
        let Ok(mut agent) = agent.try_lock() else {
            if !idle.get(&id).is_some_and(|state| state.released) {
                idle.remove(&id);
            }
            continue;
        };
        let now = Instant::now();
        let activity_idle = crate::session_metrics::last_activity_age_secs(&id).map(Duration::from_secs);
        let state = idle
            .entry(id.clone())
            .or_insert_with(|| IdleState::new(last_status_change));
        state.observe_status(last_status_change);
        let status_idle = last_status_change.elapsed();
        if !state.due(now, threshold, status_idle, activity_idle) {
            if let Some(remaining) = state.remaining(now, threshold, status_idle, activity_idle) {
                earliest_remaining = Some(earliest_remaining.map_or(remaining, |best| best.min(remaining)));
            }
            continue;
        }
        before.get_or_insert_with(|| crate::process_memory::snapshot_with_source("server_idle_hibernation_before"));
        let Some(released) = agent.hibernate_idle_caches() else {
            // A pending alert, compaction or live tool resets the idle window,
            // so a session a tool holds is retried after a whole threshold.
            state.since = now;
            continue;
        };
        if let Some(writer) = agent.release_idle_writer() {
            released_writers.push(writer);
        }
        state.released = true;
        releases.push((id, released));
    }
    if !released_writers.is_empty() {
        super::client_disconnect_cleanup::blocking_session_io(move || drop(released_writers));
    }
    if !releases.is_empty() {
        // RSS is process-wide, not a per-session metric, so purge the retained
        // heap once, after every Agent and roster lock is released.
        crate::process_memory::release_retained_heap("server_idle_hibernation");
        let after = crate::process_memory::snapshot_with_source("server_idle_hibernation_after");
        let before =
            before.unwrap_or_else(|| crate::process_memory::snapshot_with_source("server_idle_hibernation_before"));
        let session_ids = releases.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>().join(",");
        let provider_cache_bytes: usize = releases.iter().map(|(_, release)| release.provider_cache_bytes).sum();
        let tool_index_entries: usize = releases.iter().map(|(_, release)| release.tool_index_entries).sum();
        crate::logging::info(&format!(
            "Server idle hibernation: sessions={session_ids} mode=derived_caches provider_cache_json_bytes={provider_cache_bytes} tool_index_entries={tool_index_entries} rss_before_bytes={:?} rss_after_bytes={:?} rss_released_bytes={:?}",
            before.rss_bytes,
            after.rss_bytes,
            before
                .rss_bytes
                .zip(after.rss_bytes)
                .map(|(before, after)| before as i128 - after as i128),
        ));
    }
    let next_wait = earliest_remaining.map_or(default_wait, |remaining| {
        remaining.clamp(CHECK_INTERVAL, MAX_CHECK_INTERVAL)
    });
    (releases.len(), next_wait)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Agent;
    use crate::provider::{EventStream, Provider};
    use crate::tool::Registry;
    use async_trait::async_trait;

    struct IdleTestProvider;

    #[async_trait]
    impl Provider for IdleTestProvider {
        async fn complete(
            &self,
            _messages: &[crate::message::Message],
            _tools: &[crate::message::ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<EventStream> {
            Ok(Box::pin(futures::stream::empty()))
        }
        fn name(&self) -> &str {
            "idle-test"
        }
        fn model(&self) -> String {
            "idle-test-model".to_string()
        }
        fn fork(&self) -> Arc<dyn Provider> {
            Arc::new(Self)
        }
    }

    struct HomeEnvGuard(Option<std::ffi::OsString>);

    impl Drop for HomeEnvGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => crate::env::set_var("HORON_HOME", value),
                None => crate::env::remove_var("HORON_HOME"),
            }
            crate::config::invalidate_config_cache();
        }
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn contended_lock_after_hibernation_does_not_rehibernate_same_idle_window() {
        let _lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("temp home");
        let _home_guard = HomeEnvGuard(std::env::var_os("HORON_HOME"));
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::invalidate_config_cache();

        let provider: Arc<dyn Provider> = Arc::new(IdleTestProvider);
        let registry = Registry::new(provider.clone()).await;
        let agent = Arc::new(tokio::sync::Mutex::new(Agent::new(provider, registry)));
        let session_id = agent.lock().await.session_id().to_string();

        let sessions: SessionAgents = Arc::new(RwLock::new(HashMap::from([(session_id.clone(), Arc::clone(&agent))])));
        let stale_change = Instant::now() - Duration::from_secs(60);
        let member = SwarmMember {
            session_id: session_id.clone(),
            event_tx: tokio::sync::mpsc::unbounded_channel().0,
            event_txs: HashMap::new(),
            working_dir: None,
            swarm_id: None,
            swarm_enabled: false,
            status: "ready".to_string(),
            detail: None,
            task_label: None,
            friendly_name: None,
            report_back_to_session_id: None,
            latest_completion_report: None,
            role: "agent".to_string(),
            joined_at: stale_change,
            last_status_change: stale_change,
            is_headless: false,
            output_tail: None,
            todo_progress: None,
            todo_items: Vec::new(),
            runtime: Default::default(),
        };
        let members: SwarmMembers = Arc::new(RwLock::new(HashMap::from([(session_id.clone(), member)])));
        let mut idle = HashMap::new();
        let threshold = Duration::from_secs(10);

        assert_eq!(reclaim_idle_caches(&sessions, &members, &mut idle, threshold).await, 1);

        // Simulate lock contention on a subsequent tick while the session stays idle.
        let held = agent.lock().await;
        assert_eq!(reclaim_idle_caches(&sessions, &members, &mut idle, threshold).await, 0);
        drop(held);

        // Once the lock is free again, the already-hibernated window must not re-hibernate.
        assert_eq!(reclaim_idle_caches(&sessions, &members, &mut idle, threshold).await, 0);
    }
}

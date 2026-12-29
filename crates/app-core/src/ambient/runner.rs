#![cfg_attr(test, allow(clippy::await_holding_lock))]

//! Background ambient mode runner.
//!
//! Spawned by the server when ambient mode is enabled. Manages the lifecycle of
//! ambient cycles: scheduling, spawning agent sessions, handling results, and
//! providing status for the TUI widget and debug socket.

use crate::agent::Agent;
use crate::ambient::{
    self, AmbientCycleResult, AmbientLock, AmbientManager, AmbientState, AmbientStatus, CycleStatus, ScheduleTarget,
    ScheduledItem,
};
use crate::ambient_scheduler::{AdaptiveScheduler, AmbientSchedulerConfig};
use crate::config::config;
use crate::logging;
use crate::memory::MemoryManager;
use crate::notifications::NotificationDispatcher;
use crate::provider::Provider;
use crate::safety::SafetySystem;
use crate::session::Session;
use crate::tool;
use crate::tool::ambient as ambient_tools;
use horon_agent_agent_runtime::SoftInterruptQueue;
use horon_agent_time::{Duration as TimeDelta, Timestamp};
use std::sync::Arc;
use tokio::sync::{Notify, RwLock};

const MAX_IDLE_POLL_SECS: u64 = 30;
/// What a session at work answers to a notification that wants it idle.
pub(crate) const SESSION_BUSY: &str = "is at work";
/// When a loop that found its session at work looks again.
const BUSY_RETRY: TimeDelta = TimeDelta::seconds(15);

/// Ambient turns do not register in the daemon's session table. Hold a read
/// guard from claiming work through its durable result, never while asleep.
pub(crate) static ACTIVE_WORK: RwLock<()> = RwLock::const_new(());

/// The ID stamp (`YYYYMMDD_HHMMSS`, in UTC) an ambient transcript is named
/// after, the same text the previous clock formatter produced.
fn ambient_session_stamp() -> String {
    let now = Timestamp::now().utc();
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

/// The model of `[ambient]`, at its `provider` when it names one. A provider
/// alone means that profile's default model.
fn configured_model(config: &crate::config::Config) -> anyhow::Result<Option<String>> {
    let set = |value: &Option<String>| {
        let value = value.as_deref().map(str::trim)?;
        (!value.is_empty()).then(|| value.to_string())
    };
    let ambient = &config.ambient;
    let Some(provider) = set(&ambient.provider) else {
        return Ok(set(&ambient.model));
    };
    let profile = config.providers.get(&provider);
    let model = set(&ambient.model).or_else(|| set(&profile?.default_model));
    let Some(model) = model else {
        anyhow::bail!("[ambient] provider = \"{provider}\" has no default model: set `model` under [ambient] too");
    };
    let known = profile.is_some()
        || crate::provider_catalog::openai_compatible_profile_by_id(&provider).is_some()
        || matches!(provider.as_str(), "openai" | "openai-api" | "openai-oauth");
    anyhow::ensure!(known, "[ambient] provider = \"{provider}\" names no provider profile");
    Ok(Some(format!("{provider}:{model}")))
}

/// Seconds until a future scheduled wake, or `None` when none is set or the
/// wake time has already passed.
fn secs_until_wake(status: &AmbientStatus) -> Option<u64> {
    let AmbientStatus::Scheduled { next_wake } = status else {
        return None;
    };
    ambient::due::secs_until(*next_wake, Timestamp::now())
}

/// The limit of `[ambient]` that leaves nothing for a cycle now, if one does.
fn daily_stop() -> Option<ambient::budget::Stop> {
    let limits = ambient::budget::Limits::configured();
    let now = Timestamp::now();
    match ambient::budget::Spent::load(now) {
        Ok(spent) => spent.stop(limits, now),
        // The first request of the cycle refuses and says why.
        Err(_) => None,
    }
}

/// Re-read enabled on each loop iteration, without overriding an explicit stop.
/// Config edits take effect on the next wake, not on the config cache's cadence.
fn ambient_allowed(status: &AmbientStatus) -> bool {
    config().ambient.enabled && !matches!(status, AmbientStatus::Disabled)
}

/// Shared ambient runner state, accessible from the server, debug socket, and TUI.
#[derive(Clone)]
pub struct AmbientRunnerHandle {
    inner: Arc<AmbientRunnerInner>,
}

struct AmbientRunnerInner {
    /// Current snapshot of ambient state (for queries)
    state: RwLock<AmbientState>,
    /// Queue item count for widget
    queue_count: RwLock<usize>,
    /// Next queue item context preview
    next_queue_preview: RwLock<Option<String>>,
    /// Wake notify (nudge the loop to re-check sooner)
    wake_notify: Notify,
    /// Whether the runner loop is active
    running: RwLock<bool>,
    /// Safety system shared with ambient tools
    safety: Arc<SafetySystem>,
    /// Notification dispatcher for ntfy and desktop alerts
    notifier: NotificationDispatcher,
    /// Number of active user sessions (for pause logic)
    active_user_sessions: RwLock<usize>,
    /// Soft interrupt queue for the currently-running ambient agent (if any).
    /// Exposed so client replies reach the running cycle between turns.
    active_cycle_queue: RwLock<Option<SoftInterruptQueue>>,
}

/// Stop a loop whose session is gone.
fn end_loop(id: &str) {
    match AmbientManager::new().and_then(|mut manager| manager.cancel_schedule(id)) {
        Ok(_) => logging::info(&format!("Ambient runner: ended loop {id}; its session is gone")),
        Err(error) => logging::warn(&format!("Ambient runner: could not end loop {id}: {error}")),
    }
}

/// Whether the session's store refused a write because another process has it.
fn owned_elsewhere(error: &anyhow::Error) -> bool {
    use horon_agent_session_store::{StoreError, StoreErrorCode};
    error
        .downcast_ref::<StoreError>()
        .is_some_and(|error| error.code == StoreErrorCode::Busy)
}

impl AmbientRunnerHandle {
    pub fn new(safety: Arc<SafetySystem>) -> Self {
        let state = AmbientState::load().unwrap_or_default();
        Self {
            inner: Arc::new(AmbientRunnerInner {
                state: RwLock::new(state),
                queue_count: RwLock::new(0),
                next_queue_preview: RwLock::new(None),
                wake_notify: Notify::new(),
                running: RwLock::new(false),
                safety,
                notifier: NotificationDispatcher::new(),
                active_user_sessions: RwLock::new(0),
                active_cycle_queue: RwLock::new(None),
            }),
        }
    }

    /// Nudge the ambient loop to check sooner (e.g., after session close/crash).
    pub fn nudge(&self) {
        self.inner.wake_notify.notify_one();
    }

    /// Check if the runner loop is active.
    pub async fn is_running(&self) -> bool {
        *self.inner.running.read().await
    }

    /// Get current ambient state snapshot.
    pub async fn state(&self) -> AmbientState {
        self.inner.state.read().await.clone()
    }

    /// Get a reference to the safety system (for debug socket permission commands).
    pub fn safety(&self) -> &Arc<SafetySystem> {
        &self.inner.safety
    }

    /// Manually trigger an ambient cycle (returns immediately, cycle runs async).
    pub async fn trigger(&self) {
        // Set status to idle so should_run returns true
        let mut state = self.inner.state.write().await;
        if matches!(state.status, AmbientStatus::Scheduled { .. } | AmbientStatus::Idle) {
            state.status = AmbientStatus::Idle;
            // The loop decides by the saved state whether a cycle is due.
            if let Err(error) = state.save() {
                logging::warn(&format!("Ambient runner: trigger was not saved: {error:#}"));
            }
        }
        drop(state);
        self.inner.wake_notify.notify_one();
    }

    /// Stop the ambient loop.
    pub async fn stop(&self) {
        let mut state = self.inner.state.write().await;
        state.status = AmbientStatus::Disabled;
        let _ = state.save();
        drop(state);
        self.inner.wake_notify.notify_one();
    }

    /// Start (or restart) the ambient loop. If the loop exited due to Disabled
    /// status, this resets the state to Idle and spawns a new loop task.
    pub async fn start(&self, provider: Arc<dyn Provider>) -> bool {
        let already_running = *self.inner.running.read().await;
        if already_running {
            return false;
        }
        {
            let mut state = self.inner.state.write().await;
            state.status = AmbientStatus::Idle;
            let _ = state.save();
        }
        let handle = self.clone();
        tokio::spawn(async move {
            handle.run_loop(provider).await;
        });
        true
    }

    /// Get status JSON for debug socket.
    pub async fn status_json(&self) -> String {
        let state = self.state().await;
        let running = self.is_running().await;
        let active_sessions = *self.inner.active_user_sessions.read().await;

        let (
            queue_count,
            next_preview,
            next_due,
            overdue_queue_count,
            reminder_count,
            next_reminder_preview,
            next_reminder_due,
            overdue_reminder_count,
        ) = match AmbientManager::new() {
            Ok(mgr) => {
                let now = Timestamp::now();
                let items = mgr.queue().items();
                let queue_count = items.len();
                let next_item = items.iter().min_by_key(|item| item.scheduled_for);
                let overdue_queue_count = items.iter().filter(|item| item.scheduled_for <= now).count();
                let reminder_items: Vec<_> = items.iter().filter(|item| item.target.is_direct_delivery()).collect();
                let reminder_count = reminder_items.len();
                let next_reminder = reminder_items.iter().min_by_key(|item| item.scheduled_for).copied();
                let overdue_reminder_count = reminder_items.iter().filter(|item| item.scheduled_for <= now).count();

                (
                    queue_count,
                    next_item.map(|item| item.task_description.as_deref().unwrap_or(&item.context).to_string()),
                    next_item.map(|item| item.scheduled_for.to_rfc3339()),
                    overdue_queue_count,
                    reminder_count,
                    next_reminder.map(|item| item.task_description.as_deref().unwrap_or(&item.context).to_string()),
                    next_reminder.map(|item| item.scheduled_for.to_rfc3339()),
                    overdue_reminder_count,
                )
            }
            Err(_) => (0, None, None, 0, 0, None, None, 0),
        };

        let status_str = match &state.status {
            AmbientStatus::Idle => "idle".to_string(),
            AmbientStatus::Running { detail } => format!("running: {}", detail),
            AmbientStatus::Scheduled { next_wake } => {
                let until = *next_wake - Timestamp::now();
                let mins = until.whole_minutes().max(0) as u32;
                format!("scheduled (in {})", crate::ambient::format_minutes_human(mins))
            }
            AmbientStatus::Paused { reason } => format!("paused: {}", reason),
            AmbientStatus::Disabled => "disabled".to_string(),
        };

        let limits = ambient::budget::Limits::configured();
        let spent = ambient::budget::Spent::load(Timestamp::now()).ok();
        serde_json::json!({
            "last_24_hours": {
                "tokens": spent.as_ref().map(|spent| spent.tokens()),
                "tokens_limit": limits.tokens,
                "usd": spent.as_ref().map(|spent| spent.usd()),
                "usd_limit": limits.usd,
                "responses_without_a_price": spent.as_ref().map(|spent| spent.unpriced()),
            },
            "enabled": config().ambient.enabled,
            "status": status_str,
            "loop_running": running,
            "total_cycles": state.total_cycles,
            "last_run": state.last_run.map(|t| t.to_rfc3339()),
            "last_summary": state.last_summary,
            "last_memories_modified": state.last_memories_modified,
            "last_compactions": state.last_compactions,
            "queue_count": queue_count,
            "next_queue_preview": next_preview,
            "next_queue_due": next_due,
            "overdue_queue_count": overdue_queue_count,
            "reminder_count": reminder_count,
            "next_reminder_preview": next_reminder_preview,
            "next_reminder_due": next_reminder_due,
            "overdue_reminder_count": overdue_reminder_count,
            "scheduled_task_count": reminder_count,
            "next_scheduled_task_preview": next_reminder_preview,
            "next_scheduled_task_due": next_reminder_due,
            "overdue_scheduled_task_count": overdue_reminder_count,
            "active_user_sessions": active_sessions,
        })
        .to_string()
    }

    /// Get queue items JSON for debug socket.
    pub async fn queue_json(&self) -> String {
        match AmbientManager::new() {
            Ok(mgr) => {
                let items: Vec<serde_json::Value> = mgr
                    .queue()
                    .items()
                    .iter()
                    .map(|item| {
                        let (target_kind, target_session_id, target_parent_session_id) = match &item.target {
                            ScheduleTarget::Ambient => ("ambient", None, None),
                            ScheduleTarget::Session { session_id } => ("session", Some(session_id.clone()), None),
                            ScheduleTarget::Spawn { parent_session_id } => {
                                ("spawn", None, Some(parent_session_id.clone()))
                            }
                        };
                        let overdue_seconds = (Timestamp::now() - item.scheduled_for).whole_seconds().max(0);
                        serde_json::json!({
                            "id": item.id,
                            "scheduled_for": item.scheduled_for.to_rfc3339(),
                            "context": item.context,
                            "task_description": item.task_description,
                            "priority": format!("{:?}", item.priority),
                            "created_at": item.created_at.to_rfc3339(),
                            "target_kind": target_kind,
                            "target_session_id": target_session_id,
                            "target_parent_session_id": target_parent_session_id,
                            "working_dir": item.working_dir,
                            "relevant_files": item.relevant_files,
                            "git_branch": item.git_branch,
                            "overdue": item.scheduled_for <= Timestamp::now(),
                            "overdue_seconds": overdue_seconds,
                        })
                    })
                    .collect();
                serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_string())
            }
            Err(e) => format!("{{\"error\": \"{}\"}}", e),
        }
    }

    /// Get recent transcript log summaries.
    pub async fn log_json(&self) -> String {
        let transcripts_dir = match crate::storage::horon_agent_dir() {
            Ok(d) => d.join("ambient").join("transcripts"),
            Err(e) => return format!("{{\"error\": \"{}\"}}", e),
        };

        if !transcripts_dir.exists() {
            return "[]".to_string();
        }

        let mut entries: Vec<serde_json::Value> = Vec::new();
        if let Ok(dir) = std::fs::read_dir(&transcripts_dir) {
            let mut files: Vec<_> = dir.flatten().collect();
            files.sort_by_key(|entry| std::cmp::Reverse(entry.file_name()));
            files.truncate(20);

            for entry in files {
                let path = entry.path();
                if std::fs::metadata(&path).is_ok_and(|meta| meta.is_file())
                    && let Ok(content) = std::fs::read_to_string(&path)
                    && let Ok(transcript) = serde_json::from_str::<crate::safety::AmbientTranscript>(&content)
                {
                    entries.push(serde_json::json!({
                        "session_id": transcript.session_id,
                        "started_at": transcript.started_at.to_rfc3339(),
                        "ended_at": transcript.ended_at.map(|t| t.to_rfc3339()),
                        "status": format!("{:?}", transcript.status),
                        "summary": transcript.summary,
                        "memories_modified": transcript.memories_modified,
                        "compactions": transcript.compactions,
                    }));
                }
            }
        }

        serde_json::to_string_pretty(&entries).unwrap_or_else(|_| "[]".to_string())
    }

    async fn wait_for_request_done(client: &mut crate::server::Client, request_id: u64) -> anyhow::Result<()> {
        loop {
            match client.read_event().await? {
                crate::protocol::ServerEvent::Done { id } if id == request_id => return Ok(()),
                crate::protocol::ServerEvent::Error { id, message, .. } if id == request_id => {
                    anyhow::bail!(message)
                }
                _ => continue,
            }
        }
    }

    async fn notify_live_session(&self, session_id: &str, message: &str, only_if_idle: bool) -> anyhow::Result<()> {
        let mut client = crate::server::Client::connect().await?;
        let request_id = client.notify_session(session_id, message, only_if_idle).await?;
        Self::wait_for_request_done(&mut client, request_id).await
    }

    /// Resume a scheduled session by running one more turn on its transcript.
    async fn resume_dead_session_with_reminder(
        &self,
        provider: &Arc<dyn Provider>,
        item: &ScheduledItem,
        session_id: &str,
    ) -> anyhow::Result<()> {
        let reminder = ambient::format_scheduled_session_message(item);
        self.resume_session_with_message(provider, session_id, &reminder).await
    }

    async fn spawn_session_for_scheduled_item(
        &self,
        provider: &Arc<dyn Provider>,
        item: &ScheduledItem,
        parent_session_id: &str,
    ) -> anyhow::Result<String> {
        let mut child = match Session::load(parent_session_id) {
            Ok(parent) => {
                let mut child = Session::create(
                    Some(parent_session_id.to_string()),
                    Some(
                        item.task_description
                            .clone()
                            .unwrap_or_else(|| "Scheduled task".to_string()),
                    ),
                );
                child.inherit_history(&parent)?;
                child.inherit_choices(&parent);
                child.inherit_cache_root(&parent);
                child.compaction = parent.compaction.clone();
                child.provider_key = parent.provider_key.clone();
                child.route_api_method = parent.route_api_method.clone();
                child.model = parent
                    .effective_agent_model("ambient", configured_model(&crate::config::Config::load())?)
                    .filter(|model| model != "inherit")
                    .or_else(|| parent.model.clone());
                child.agent_model_overrides = parent.agent_model_overrides.clone();
                child.subagent_model = parent.subagent_model.clone();
                child.model_preset = parent.model_preset.clone();
                child.improve_mode = parent.improve_mode;
                child.autoreview_enabled = parent.autoreview_enabled;
                child.autojudge_enabled = parent.autojudge_enabled;
                child.is_debug = parent.is_debug;
                child.memory_injections = parent.memory_injections.clone();
                child.replay_events = parent.replay_events.clone();
                child.working_dir = item.working_dir.clone().or(parent.working_dir.clone());
                child
            }
            Err(err) => {
                logging::warn(&format!(
                    "Ambient runner: failed to load parent session {} for spawned scheduled task {}; creating a fresh child instead: {}",
                    parent_session_id, item.id, err
                ));
                let mut child = Session::create(
                    Some(parent_session_id.to_string()),
                    Some(
                        item.task_description
                            .clone()
                            .unwrap_or_else(|| "Scheduled task".to_string()),
                    ),
                );
                child.working_dir = item.working_dir.clone();
                child
            }
        };
        child.status = crate::session::SessionStatus::Closed;
        child.save()?;

        let child_session_id = child.id.clone();
        let child_is_debug = child.is_debug;
        let child_working_dir = child.working_dir.clone();
        let cycle_provider = provider.fork();
        let registry = tool::Registry::for_session(cycle_provider.clone(), child_working_dir.as_deref()).await;

        let mut agent = Agent::new_with_session(cycle_provider, registry, child, None);
        agent.set_debug(child_is_debug);
        if item.working_dir.is_some() {
            agent.set_working_dir_for_pending_context(item.working_dir.clone());
        }

        let reminder = ambient::format_scheduled_session_message(item);
        let _ = agent
            .run_once_capture_with_display_role(&reminder, Some(crate::session::StoredDisplayRole::System))
            .await?;
        agent.mark_closed();
        Ok(child_session_id)
    }

    async fn deliver_scheduled_direct_item(
        &self,
        provider: &Arc<dyn Provider>,
        item: &ScheduledItem,
    ) -> anyhow::Result<()> {
        match &item.target {
            ScheduleTarget::Ambient => Ok(()),
            ScheduleTarget::Session { session_id } => {
                let reminder = ambient::format_scheduled_session_message(item);
                match self
                    .notify_live_session(session_id, &reminder, item.repeat.is_some())
                    .await
                {
                    Ok(()) => {
                        logging::info(&format!(
                            "Ambient runner: delivered scheduled task {} to live session {}",
                            item.id, session_id
                        ));
                        Ok(())
                    }
                    // A loop does not break into a turn, and its runs do not pile up.
                    // A session in its reconnect grace is free again soon.
                    Err(err) if err.to_string().contains(SESSION_BUSY) => {
                        AmbientManager::new()?.postpone(item, BUSY_RETRY)
                    }
                    Err(err) => {
                        logging::info(&format!(
                            "Ambient runner: live delivery for {} fell back to headless resume: {}",
                            session_id, err
                        ));
                        match self.resume_dead_session_with_reminder(provider, item, session_id).await {
                            // Another process, such as `horon run`, is using the session.
                            Err(error) if owned_elsewhere(&error) => AmbientManager::new()?.postpone(item, BUSY_RETRY),
                            result => result,
                        }
                    }
                }
            }
            ScheduleTarget::Spawn { parent_session_id } => {
                let spawned_session_id = self
                    .spawn_session_for_scheduled_item(provider, item, parent_session_id)
                    .await?;
                logging::info(&format!(
                    "Ambient runner: spawned scheduled task {} into child session {} from {}",
                    item.id, spawned_session_id, parent_session_id
                ));
                Ok(())
            }
        }
    }

    async fn deliver_ready_direct_items(&self, provider: &Arc<dyn Provider>, items: Vec<ScheduledItem>) {
        for item in items {
            if let Err(e) = self.deliver_scheduled_direct_item(provider, &item).await {
                logging::error(&format!(
                    "Ambient runner: failed to deliver scheduled direct item {}: {}",
                    item.id, e
                ));
                if let ScheduleTarget::Session { session_id } = &item.target
                    && item.repeat.is_some()
                    && !crate::session::session_exists(session_id)
                {
                    end_loop(&item.id);
                }
            }
        }
    }

    /// Start the background ambient loop. Call from a tokio::spawn.
    pub async fn run_loop(self, provider: Arc<dyn Provider>) {
        {
            let mut running = self.inner.running.write().await;
            *running = true;
        }
        logging::info("Ambient runner: starting background loop");

        let amb_config = &config().ambient;
        let scheduler_config = AmbientSchedulerConfig {
            min_interval_minutes: amb_config.min_interval_minutes,
            max_interval_minutes: amb_config.max_interval_minutes,
            pause_on_active_session: amb_config.pause_on_active_session,
            ..Default::default()
        };
        let mut scheduler = AdaptiveScheduler::new(scheduler_config);

        // Initialize safety system for ambient tools
        ambient_tools::init_safety_system(Arc::clone(&self.inner.safety));

        // One startup sweep: rebuild wait records a corrupt-store recovery may
        // have dropped, and replay events a client still owes an ack for.
        {
            let _work = ACTIVE_WORK.read().await;
            self.reconcile_blocked_approvals().await;
        }

        // No cycle for a due task before this, however the last one ended.
        let mut not_before = None;

        loop {
            // Resume runs whose approval landed while nobody was watching. This
            // runs on every iteration, including the ones that only sleep.
            {
                let _work = ACTIVE_WORK.read().await;
                self.resume_blocked_approvals(&provider).await;
            }

            // Check state
            let state = { self.inner.state.read().await.clone() };

            let ambient_allowed = ambient_allowed(&state.status);

            if ambient_allowed {
                // Update scheduler's user-active state
                let active_sessions = *self.inner.active_user_sessions.read().await;
                scheduler.set_user_active(active_sessions > 0);

                // Check if we should pause
                if scheduler.should_pause() {
                    let mut s = self.inner.state.write().await;
                    s.status = AmbientStatus::Paused {
                        reason: "user session active".to_string(),
                    };
                    drop(s);

                    // Sleep until nudged or 60s
                    tokio::select! {
                        _ = self.inner.wake_notify.notified() => {},
                        _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {},
                    }
                    continue;
                }

                // Drop stale permission requests whose originating session is no longer active.
                match self.inner.safety.expire_dead_session_requests("ambient_runner_gc") {
                    Ok(expired) if !expired.is_empty() => {
                        logging::info(&format!(
                            "Ambient runner: expired {} stale permission request(s)",
                            expired.len()
                        ));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        logging::warn(&format!(
                            "Ambient runner: failed to expire stale permission requests: {}",
                            e
                        ));
                    }
                }
            }

            let delivery = ACTIVE_WORK.read().await;
            // Load manager to check should_run and update queue info
            let (should_run, mgr_status, ready_direct_items, next_direct_due, task_wake) = match AmbientManager::new() {
                Ok(mut mgr) => {
                    let ready_direct_items = mgr.take_ready_direct_items();
                    let next_direct_due = mgr
                        .queue()
                        .items()
                        .iter()
                        .filter(|item| item.target.is_direct_delivery())
                        .map(|item| item.scheduled_for)
                        .min();
                    // Update queue info for widget
                    {
                        let mut qc = self.inner.queue_count.write().await;
                        *qc = mgr.queue().len();
                    }
                    {
                        let mut qp = self.inner.next_queue_preview.write().await;
                        *qp = mgr.queue().peek_next().map(|i| i.context.clone());
                    }
                    let waits = mgr.waits_for_its_time();
                    let task_wake = waits
                        .then(|| ambient::due::next_wake(mgr.queue().items(), not_before))
                        .flatten();
                    let task_due = task_wake.is_some_and(|wake| wake <= Timestamp::now());
                    (
                        ambient_allowed && (mgr.should_run() || task_due),
                        Some(mgr.state().status.clone()),
                        ready_direct_items,
                        next_direct_due,
                        task_wake,
                    )
                }
                Err(e) => {
                    logging::error(&format!("Ambient runner: failed to load manager: {e:#}"));
                    (false, None, Vec::new(), None, None)
                }
            };

            if !ready_direct_items.is_empty() {
                self.deliver_ready_direct_items(&provider, ready_direct_items).await;
            }

            drop(delivery);
            let stop = should_run.then(daily_stop).flatten();
            if let Some(stop) = &stop {
                logging::info(&format!("Ambient runner: {}", stop.reason));
                let mut state = self.inner.state.write().await;
                // Looked at again soon, as the limit in the config may be raised.
                let look_again =
                    Timestamp::now() + TimeDelta::seconds(scheduler.calculate_interval(None).as_secs() as i64);
                state.status = AmbientStatus::Scheduled {
                    next_wake: stop.until.min(look_again),
                };
                state.last_summary = Some(format!(
                    "{}; the next cycle waits until {}",
                    stop.reason,
                    stop.until.to_rfc3339_opts(horon_agent_time::Precision::Seconds, true)
                ));
                if let Err(error) = state.save() {
                    logging::warn(&format!("Ambient runner: state was not saved: {error:#}"));
                }
            }

            if !should_run || stop.is_some() {
                let now = Timestamp::now();
                let sleep_secs = if ambient_allowed {
                    let interval = scheduler.calculate_interval(None).as_secs().max(MAX_IDLE_POLL_SECS);
                    let next_direct_secs = next_direct_due
                        .map(|next| ambient::due::secs_until(next, now).unwrap_or(1))
                        .unwrap_or(interval);
                    let wake = if stop.is_some() {
                        secs_until_wake(&self.inner.state.read().await.status)
                    } else {
                        match mgr_status.as_ref() {
                            Some(status) => secs_until_wake(status),
                            None => None,
                        }
                    }
                    .unwrap_or(interval);
                    // A task wake is set only while the runner waits for its
                    // next scheduled cycle; when a daily budget holds it back,
                    // waking early for a task cannot run it.
                    let task = if stop.is_some() {
                        interval
                    } else {
                        task_wake
                            .map(|wake| ambient::due::secs_until(wake, now).unwrap_or(1))
                            .unwrap_or(interval)
                    };
                    interval.min(next_direct_secs).min(wake).min(task).max(1)
                } else {
                    next_direct_due
                        .map(|next| ambient::due::secs_until(next, now).unwrap_or(1))
                        .map(|secs| secs.clamp(1, MAX_IDLE_POLL_SECS))
                        .unwrap_or(MAX_IDLE_POLL_SECS)
                };

                logging::debug(&format!("Ambient runner: not time to run, sleeping {}s", sleep_secs));

                tokio::select! {
                    _ = self.inner.wake_notify.notified() => {
                        logging::info("Ambient runner: nudged awake");
                    },
                    _ = tokio::time::sleep(std::time::Duration::from_secs(sleep_secs)) => {},
                }
                continue;
            }

            // Try to acquire lock
            let lock = match AmbientLock::try_acquire() {
                Ok(Some(lock)) => lock,
                Ok(None) => {
                    logging::info("Ambient runner: another instance holds the lock, waiting");
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    continue;
                }
                Err(e) => {
                    logging::error(&format!("Ambient runner: lock error: {}", e));
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    continue;
                }
            };

            let cycle = ACTIVE_WORK.read().await;
            // Run a cycle
            logging::info("Ambient runner: starting ambient cycle");
            self.set_running_detail("starting cycle").await;

            let cycle_result = self.run_cycle_inner(&provider).await;

            // Clear the soft interrupt queue — cycle is done
            {
                let mut aq = self.inner.active_cycle_queue.write().await;
                *aq = None;
            }

            let failed = cycle_result.is_err();
            match cycle_result {
                Ok((result, due_ids)) => {
                    logging::info(&format!(
                        "Ambient cycle complete: {} memories modified, {} compactions",
                        result.memories_modified, result.compactions
                    ));

                    // Update state
                    match AmbientManager::new() {
                        Ok(mut mgr) => {
                            // Only a cycle that finished its own work takes due
                            // tasks out of the queue; interrupted or incomplete
                            // cycles leave them for a later attempt.
                            if matches!(result.status, CycleStatus::Complete)
                                && let Err(error) = mgr.finish_cycle(&due_ids)
                            {
                                logging::warn(&format!("Ambient runner: finished tasks stay queued: {error:#}"));
                            }
                            if let Err(error) = mgr.record_cycle_result(result.clone()) {
                                logging::warn(&format!("Ambient runner: cycle result was not recorded: {error:#}"));
                            }
                        }
                        Err(error) => {
                            logging::warn(&format!(
                                "Ambient runner: failed to load manager after cycle: {error:#}"
                            ));
                        }
                    }
                    let mut s = self.inner.state.write().await;
                    s.record_cycle(&result);
                    if let AmbientStatus::Scheduled { next_wake } = &mut s.status {
                        let earliest = TimeDelta::minutes(i64::from(amb_config.min_interval_minutes));
                        *next_wake = (*next_wake).max(Timestamp::now() + earliest);
                    }
                    let _ = s.save();

                    scheduler.on_successful_cycle();

                    // Save transcript
                    let transcript = crate::safety::AmbientTranscript {
                        session_id: format!("ambient_{}", ambient_session_stamp()),
                        started_at: result.started_at,
                        ended_at: Some(result.ended_at),
                        status: match result.status {
                            CycleStatus::Complete => crate::safety::TranscriptStatus::Complete,
                            CycleStatus::Interrupted => crate::safety::TranscriptStatus::Interrupted,
                            CycleStatus::Incomplete => crate::safety::TranscriptStatus::Incomplete,
                        },
                        provider: provider.name().to_string(),
                        model: provider.model(),
                        actions: Vec::new(),
                        pending_permissions: self.inner.safety.pending_requests().len(),
                        summary: Some(result.summary.clone()),
                        compactions: result.compactions,
                        memories_modified: result.memories_modified,
                        conversation: result.conversation.clone(),
                    };
                    let _ = self.inner.safety.save_transcript(&transcript);

                    // Send notifications (fire-and-forget)
                    self.inner.notifier.dispatch_cycle_summary(&transcript);

                    // Stored memories are recalled directly by Jev, so ambient
                    // cycles must not initialize or backfill an embedding model.
                }
                Err(e) => {
                    let failure = format!("Ambient cycle failed: {e:#}");
                    logging::error(&failure);
                    scheduler.on_rate_limit_hit();

                    let mut s = self.inner.state.write().await;
                    s.status = AmbientStatus::Idle;
                    // Shown by `horon ambient status`, which else looks as if
                    // no cycle had ever been due.
                    s.last_summary = Some(failure);
                    let _ = s.save();
                }
            }

            // Release lock
            let _ = lock.release();

            // Calculate next sleep interval
            let interval = scheduler.calculate_interval(None);
            let mut sleep_secs = interval.as_secs().max(30);
            // A task that comes due may cut that short, but not after a failure.
            let earliest = if failed {
                sleep_secs as i64
            } else {
                i64::from(amb_config.min_interval_minutes) * 60
            };
            not_before = Some(Timestamp::now() + TimeDelta::seconds(earliest));

            // Update state with scheduled wake
            {
                let mut s = self.inner.state.write().await;
                // The agent may have asked for an earlier wake.
                if let Some(wake) = secs_until_wake(&s.status) {
                    sleep_secs = sleep_secs.min(wake);
                }
                if matches!(s.status, AmbientStatus::Running { .. } | AmbientStatus::Idle) {
                    s.status = AmbientStatus::Scheduled {
                        next_wake: Timestamp::now() + TimeDelta::seconds(sleep_secs as i64),
                    };
                    let _ = s.save();
                }
            }

            // Reminders and tasks that were there before the cycle keep their time.
            let queued = AmbientManager::new().map(|mgr| ambient::due::secs_until_any(mgr.queue().items(), not_before));
            if let Ok(Some(secs)) = queued {
                sleep_secs = sleep_secs.min(secs);
            }

            drop(cycle);
            logging::info(&format!("Ambient runner: next look in {}s", sleep_secs));

            tokio::select! {
                _ = self.inner.wake_notify.notified() => {
                    logging::info("Ambient runner: nudged awake after cycle");
                },
                _ = tokio::time::sleep(std::time::Duration::from_secs(sleep_secs)) => {},
            }
        }
    }

    /// Update the running status detail and persist to disk for waybar.
    async fn set_running_detail(&self, detail: &str) {
        let mut s = self.inner.state.write().await;
        s.status = AmbientStatus::Running {
            detail: detail.to_string(),
        };
        let _ = s.save();
    }

    /// Build the ambient system prompt, initial message, and the IDs of ambient
    /// tasks already due at that moment for a cycle.
    async fn build_cycle_context(
        &self,
        provider: &Arc<dyn Provider>,
        tends_memory: bool,
    ) -> anyhow::Result<(String, String, Vec<String>)> {
        let state = self.inner.state.read().await.clone();

        let now = Timestamp::now();
        let mgr = AmbientManager::new()?;
        let queue_items = ambient::due::for_cycle(mgr.queue().items());
        let due_ids: Vec<String> = queue_items
            .iter()
            .filter(|item| item.scheduled_for <= now)
            .map(|item| item.id.clone())
            .collect();

        let memory_manager = MemoryManager::new();
        let config = &config().ambient;
        let scope = ambient::CycleScope {
            graph_health: tends_memory.then(|| ambient::gather_memory_graph_health(&memory_manager)),
            proactive_branch_prefix: config.proactive_work.then(|| config.work_branch_prefix.clone()),
        };
        let recent_sessions = ambient::gather_recent_sessions(state.last_run);
        let feedback_memories = ambient::gather_feedback_memories(&memory_manager);

        let budget = ambient::ResourceBudget {
            provider: provider.name().to_string(),
            tokens_remaining_desc: match ambient::budget::Limits::configured().tokens {
                Some(max) => {
                    let spent = ambient::budget::Spent::load(now)?;
                    format!("{} of {max} in 24 hours", max.saturating_sub(spent.tokens()))
                }
                None => "unknown (adaptive)".to_string(),
            },
            window_resets_desc: "unknown".to_string(),
            user_usage_rate_desc: "estimated from history".to_string(),
            cycle_budget_desc: "stay under 50k tokens".to_string(),
        };

        let active_sessions = *self.inner.active_user_sessions.read().await;

        let system_prompt = super::prompt::build_ambient_system_prompt_at(
            &state,
            &queue_items,
            &scope,
            &recent_sessions,
            &feedback_memories,
            &budget,
            active_sessions,
            now,
        );

        let initial_message =
            "Begin your ambient cycle. Check the scheduled queue and plan your work using the `todo` tool.".to_string();

        Ok((system_prompt, initial_message, due_ids))
    }

    /// Run a single ambient cycle. Returns the cycle result.
    #[cfg(test)]
    async fn run_cycle(&self, provider: &Arc<dyn Provider>) -> anyhow::Result<AmbientCycleResult> {
        self.run_cycle_inner(provider).await.map(|(result, _)| result)
    }

    /// Run a single ambient cycle and return its result alongside the IDs of
    /// due ambient tasks presented to the cycle.
    async fn run_cycle_inner(&self, provider: &Arc<dyn Provider>) -> anyhow::Result<(AmbientCycleResult, Vec<String>)> {
        let started_at = Timestamp::now();

        self.set_running_detail("setting up tools").await;

        let cycle_provider = provider.fork();
        let registry = tool::Registry::new(cycle_provider.clone()).await;
        registry.register_ambient_tools().await;

        let mut agent = Agent::new(cycle_provider.clone(), registry);
        // No tool profile lists these, and a cycle cannot end without them.
        for name in tool::ambient::AMBIENT_TOOLS {
            agent.allow_ambient_tool(name);
        }
        self.set_running_detail("gathering context").await;
        let tends_memory = agent.effective_memory_backend() == crate::config::MemoryBackendKind::Wiki;
        let (system_prompt, initial_message, due_ids) = self.build_cycle_context(provider, tends_memory).await?;
        agent.set_debug(true);
        // A cycle that cannot use the chosen model must not run on another one,
        // which may cost far more.
        if let Some(model) = configured_model(&crate::config::Config::load())?.filter(|model| model != "inherit") {
            agent
                .set_model(&model)
                .map_err(|error| error.context(format!("[ambient] cannot use the model {model}")))?;
        }
        agent.set_system_prompt(&system_prompt);
        let ambient_session_id = agent.session_id().to_string();
        ambient_tools::register_ambient_session(ambient_session_id.clone());

        if let Err(error) = agent.admit_request() {
            ambient_tools::unregister_ambient_session(&ambient_session_id);
            agent.mark_closed();
            return Err(error);
        }

        // Clear any previous cycle result
        ambient_tools::take_cycle_result();

        // Expose the agent's soft interrupt queue so client replies can be injected mid-cycle
        {
            let mut aq = self.inner.active_cycle_queue.write().await;
            *aq = Some(agent.soft_interrupt_queue());
        }

        let continuation = "You stopped unexpectedly without calling end_ambient_cycle. \
            If you are done with your work, call end_ambient_cycle with a summary of \
            what you accomplished and schedule your next wake. \
            If you are not done, continue what you were doing.";
        let attempts = [
            ("running agent", initial_message.as_str()),
            ("continuation turn", continuation),
        ];
        let mut any_attempt_succeeded = false;
        let mut last_error: Option<anyhow::Error> = None;
        for (detail, message) in attempts {
            self.set_running_detail(detail).await;
            let outcome = agent.run_once_capture(message).await;
            let result = match (ambient_tools::take_cycle_result(), outcome) {
                (Some(result), _) => Some(result),
                (None, Err(error)) => {
                    logging::warn(&format!(
                        "Ambient cycle: agent error without end_ambient_cycle: {error:#}"
                    ));
                    if let Some(stop) = daily_stop() {
                        Some(AmbientCycleResult {
                            summary: format!("{} and stopped in the middle of a cycle", stop.reason),
                            memories_modified: 0,
                            compactions: 0,
                            proactive_work: None,
                            next_schedule: None,
                            started_at,
                            ended_at: started_at,
                            status: CycleStatus::Interrupted,
                            conversation: None,
                        })
                    } else if agent.admit_request().is_err() {
                        ambient_tools::unregister_ambient_session(&ambient_session_id);
                        agent.mark_closed();
                        return Err(error);
                    } else {
                        last_error = Some(error);
                        None
                    }
                }
                (None, Ok(_)) => {
                    any_attempt_succeeded = true;
                    None
                }
            };
            if let Some(result) = result {
                ambient_tools::unregister_ambient_session(&ambient_session_id);
                let conversation = agent.export_conversation_markdown()?;
                agent.mark_closed();
                return Ok((
                    AmbientCycleResult {
                        started_at,
                        ended_at: Timestamp::now(),
                        conversation: Some(conversation),
                        ..result
                    },
                    due_ids,
                ));
            }
            logging::info("Ambient cycle: the agent stopped without calling end_ambient_cycle");
        }

        ambient_tools::unregister_ambient_session(&ambient_session_id);
        if !any_attempt_succeeded && let Some(error) = last_error {
            agent.mark_closed();
            return Err(error);
        }

        // Forced end
        logging::warn("Ambient cycle: forced end after 2 attempts without end_ambient_cycle");
        let forced = AmbientCycleResult {
            summary: "Cycle ended without calling end_ambient_cycle (forced end after 2 attempts)".to_string(),
            memories_modified: 0,
            compactions: 0,
            proactive_work: None,
            next_schedule: None,
            started_at,
            ended_at: Timestamp::now(),
            status: CycleStatus::Incomplete,
            conversation: Some(agent.export_conversation_markdown()?),
        };
        agent.mark_closed();
        Ok((forced, due_ids))
    }
}

// ---------------------------------------------------------------------------

#[cfg(test)]
#[path = "runner_tests.rs"]
mod runner_tests;

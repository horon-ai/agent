use super::{AmbientRunnerHandle, compute_next_sleep, configured_model};
use crate::ambient::{
    AmbientManager, AmbientState, AmbientStatus, CycleStatus, Priority, ScheduleRequest, ScheduleTarget, ScheduledItem,
};
use crate::ambient_scheduler::{UsageLog, UsageRecord, UsageSource};
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::session::Session;
use anyhow::Result;
use async_stream::stream;
use async_trait::async_trait;
use horon_agent_time::{Duration as TimeDelta, Timestamp};
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex as StdMutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

#[path = "runner_live_delivery_tests.rs"]
mod live_delivery;

struct EnvVarGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvVarGuard {
    fn set_path(key: &'static str, value: &std::path::Path) -> Self {
        let prev = std::env::var_os(key);
        crate::env::set_var(key, value);
        Self { key, prev }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(prev) = self.prev.take() {
            crate::env::set_var(self.key, prev);
        } else {
            crate::env::remove_var(self.key);
        }
    }
}

#[derive(Clone, Default)]
struct StreamingTestProvider {
    responses: Arc<StdMutex<VecDeque<Vec<StreamEvent>>>>,
    calls: Arc<AtomicUsize>,
}

impl StreamingTestProvider {
    fn queue_response(&self, events: Vec<StreamEvent>) {
        self.responses.lock().unwrap().push_back(events);
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Provider for StreamingTestProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let events = self.responses.lock().unwrap().pop_front().unwrap_or_default();
        let stream = stream! {
            for event in events {
                yield Ok(event);
            }
        };
        Ok(Box::pin(stream))
    }

    fn name(&self) -> &str {
        "test"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

#[test]
fn a_cycle_runs_on_the_model_the_config_names_or_not_at_all() {
    let mut config = crate::config::Config::default();
    let cheap = crate::config::NamedProviderConfig {
        default_model: Some("small".to_string()),
        ..Default::default()
    };
    config.providers.insert("cheap".to_string(), cheap);
    let mut model = |provider: Option<&str>, model: Option<&str>| {
        config.ambient.provider = provider.map(str::to_string);
        config.ambient.model = model.map(str::to_string);
        configured_model(&config).map_err(|error| error.to_string())
    };
    assert_eq!(model(None, None), Ok(None));
    assert_eq!(model(None, Some("other")), Ok(Some("other".to_string())));
    assert_eq!(model(Some("cheap"), None), Ok(Some("cheap:small".to_string())));
    assert_eq!(model(Some("cheap"), Some("tiny")), Ok(Some("cheap:tiny".to_string())));
    let refused = model(Some("chaep"), Some("tiny")).expect_err("a misspelled profile");
    assert!(refused.contains("chaep"), "{refused}");
}

#[test]
fn daily_budget_usage_persists_tracks_remaining_and_computes_reset() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("usage.json");
    let now = Timestamp::now();

    let mut log = UsageLog::load_from(path.clone());
    // Older than 24h: pruned on save and excluded from rolling daily usage.
    log.record(UsageRecord {
        timestamp: now - TimeDelta::hours(25),
        source: UsageSource::Ambient,
        tokens_input: 9_000,
        tokens_output: 1_000,
        provider: "test".to_string(),
    });
    // User usage must not count against the ambient budget.
    log.record(UsageRecord {
        timestamp: now - TimeDelta::hours(2),
        source: UsageSource::User,
        tokens_input: 50_000,
        tokens_output: 5_000,
        provider: "test".to_string(),
    });
    let oldest_in_window = now - TimeDelta::hours(20);
    log.record_and_save(UsageRecord {
        timestamp: oldest_in_window,
        source: UsageSource::Ambient,
        tokens_input: 6_000,
        tokens_output: 1_000,
        provider: "test".to_string(),
    })
    .expect("save first record");
    log.record_and_save(UsageRecord {
        timestamp: now - TimeDelta::hours(1),
        source: UsageSource::Ambient,
        tokens_input: 3_000,
        tokens_output: 1_000,
        provider: "test".to_string(),
    })
    .expect("save second record");

    let reloaded = UsageLog::load_from(path);
    assert_eq!(reloaded.ambient_tokens_last_24h_at(now), 11_000);
    assert_eq!(reloaded.remaining_daily_budget_at(now, 15_000), 4_000);
    assert_eq!(reloaded.remaining_daily_budget_at(now, 10_000), 0);
    assert_eq!(reloaded.next_daily_budget_reset_at(now, 15_000), None);
    assert_eq!(reloaded.next_daily_budget_reset_at(now, 0), None);
    // Dropping the 7,000-token record from 20h ago lowers usage from 11,000 to 4,000 (< 10,000).
    assert_eq!(
        reloaded.next_daily_budget_reset_at(now, 10_000),
        Some(oldest_in_window + TimeDelta::hours(24))
    );
}

#[test]
fn compute_next_sleep_honors_earlier_scheduled_wake_over_max_interval() {
    let now = Timestamp::now();
    let two_hours = Duration::from_secs(120 * 60);
    let thirty_min_wake = now + TimeDelta::minutes(30);
    let ten_min_ambient = now + TimeDelta::minutes(10);
    let two_min_direct = now + TimeDelta::minutes(2);

    // Cycle requested 30m wake: must sleep 30m (+1ms), not 2h max_interval_minutes.
    let sleep_30m = compute_next_sleep(now, two_hours, &[Some(thirty_min_wake), None, None]);
    assert_eq!(sleep_30m, Duration::from_millis(30 * 60 * 1000 + 1));

    // Earlier queued ambient item wakes ahead of a later Scheduled wake.
    let sleep_10m = compute_next_sleep(now, two_hours, &[Some(thirty_min_wake), Some(ten_min_ambient), None]);
    assert_eq!(sleep_10m, Duration::from_millis(10 * 60 * 1000 + 1));

    // Direct reminder wakes ahead of ambient work.
    let sleep_2m = compute_next_sleep(
        now,
        two_hours,
        &[Some(thirty_min_wake), Some(ten_min_ambient), Some(two_min_direct)],
    );
    assert_eq!(sleep_2m, Duration::from_millis(2 * 60 * 1000 + 1));

    // Without any earlier target, falls back to the scheduler's default interval.
    assert_eq!(compute_next_sleep(now, two_hours, &[None, None]), two_hours);
}

#[test]
fn trigger_persists_idle_while_scheduled_and_due_ambient_queue_item_wakes() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("isolated home");
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    std::fs::write(temp.path().join("config.toml"), "[ambient]\nenabled = true\n").expect("write config");
    crate::config::invalidate_config_cache();

    let future = Timestamp::now() + TimeDelta::hours(2);
    let scheduled = AmbientState {
        status: AmbientStatus::Scheduled { next_wake: future },
        ..Default::default()
    };
    scheduled.save().expect("save scheduled state");

    // Before trigger: scheduled 2h out, so AmbientManager declines to run.
    let mgr_before = AmbientManager::new().expect("load manager");
    assert!(!mgr_before.should_run(), "scheduled future wake must not run yet");

    // Manual trigger must persist Idle to disk so a fresh AmbientManager runs.
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(runner.trigger());

    let reloaded_state = AmbientState::load().expect("reload state");
    assert_eq!(reloaded_state.status, AmbientStatus::Idle);
    assert!(
        AmbientManager::new().expect("reload manager").should_run(),
        "manual trigger while scheduled must allow the next cycle to start"
    );

    // Put back into Scheduled 2h out, then enqueue an already-due Ambient item:
    // AmbientManager::should_run must wake for it.
    scheduled.save().expect("re-save scheduled state");
    let mut mgr = AmbientManager::new().expect("load manager");
    assert!(!mgr.should_run());
    mgr.schedule(ScheduleRequest {
        wake_in_minutes: None,
        wake_at: Some(Timestamp::now() - TimeDelta::seconds(5)),
        context: "due ambient follow-up".to_string(),
        priority: Priority::Normal,
        target: ScheduleTarget::Ambient,
        created_by_session: "test".to_string(),
        working_dir: None,
        task_description: None,
        relevant_files: Vec::new(),
        git_branch: None,
        additional_context: None,
        repeat: None,
    })
    .expect("schedule due ambient item");
    assert!(
        AmbientManager::new().expect("reload manager with queue").should_run(),
        "due ambient queue item must wake ahead of a later Scheduled wake"
    );

    // Draining due ambient items leaves future ambient items and direct reminders intact.
    let mut mgr = AmbientManager::new().expect("load manager to drain");
    mgr.schedule(ScheduleRequest {
        wake_in_minutes: Some(30),
        wake_at: None,
        context: "future ambient".to_string(),
        priority: Priority::Normal,
        target: ScheduleTarget::Ambient,
        created_by_session: "test".to_string(),
        working_dir: None,
        task_description: None,
        relevant_files: Vec::new(),
        git_branch: None,
        additional_context: None,
        repeat: None,
    })
    .expect("schedule future ambient");
    mgr.schedule(ScheduleRequest {
        wake_in_minutes: None,
        wake_at: Some(Timestamp::now() - TimeDelta::seconds(5)),
        context: "due direct reminder".to_string(),
        priority: Priority::Normal,
        target: ScheduleTarget::Session {
            session_id: "sess_1".to_string(),
        },
        created_by_session: "test".to_string(),
        working_dir: None,
        task_description: None,
        relevant_files: Vec::new(),
        git_branch: None,
        additional_context: None,
        repeat: None,
    })
    .expect("schedule due direct reminder");

    let drained = mgr.take_ready_ambient_items();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].context, "due ambient follow-up");
    let reloaded_mgr = AmbientManager::new().expect("reload after drain");
    assert_eq!(
        reloaded_mgr.queue().len(),
        2,
        "future ambient item and due direct reminder must remain in queue"
    );
    assert!(
        !reloaded_mgr.should_run(),
        "once the due ambient item is consumed, Scheduled wake is respected again"
    );
}

#[test]
fn run_cycle_enforces_daily_token_budget_and_persists_spend() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("isolated home");
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    std::fs::write(
        temp.path().join("config.toml"),
        "[ambient]\nenabled = true\napi_daily_budget = 1000\n",
    )
    .expect("write config");
    crate::config::invalidate_config_cache();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let streaming = StreamingTestProvider::default();
        // First response invokes a tool and reports 1,200 tokens (> 1,000 budget).
        // The second model request (after tool output) and any continuation turn
        // must both be refused before contacting the provider again.
        streaming.queue_response(vec![
            StreamEvent::ToolUseStart {
                id: "call_1".to_string(),
                name: "ls".to_string(),
            },
            StreamEvent::ToolInputDelta(r#"{"path":"."}"#.to_string()),
            StreamEvent::ToolUseEnd,
            StreamEvent::TokenUsage {
                input_tokens: Some(900),
                output_tokens: Some(300),
                cache_read_input_tokens: None,
                cache_creation_input_tokens: None,
            },
            StreamEvent::MessageEnd {
                stop_reason: Some("tool_use".to_string()),
            },
        ]);
        // Queue a second response that must never be consumed.
        streaming.queue_response(vec![
            StreamEvent::TextDelta("should never run".to_string()),
            StreamEvent::MessageEnd { stop_reason: None },
        ]);
        let provider: Arc<dyn Provider> = Arc::new(streaming.clone());
        let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));

        let result = runner
            .run_cycle(&provider, Some((1_000, 1_000)))
            .await
            .expect("budget-stopped cycle returns an interrupted result");

        assert!(matches!(result.status, CycleStatus::Interrupted), "{:?}", result.status);
        assert!(
            result.summary.contains("daily token budget reached"),
            "summary should explain budget stop: {}",
            result.summary
        );
        assert_eq!(
            streaming.call_count(),
            1,
            "provider must not receive a second request or continuation turn once the budget is spent"
        );

        // Persisted usage log reflects the spent tokens immediately across reload.
        let usage = UsageLog::load();
        assert_eq!(usage.ambient_tokens_last_24h_at(Timestamp::now()), 1_200);
        assert_eq!(usage.remaining_daily_budget_at(Timestamp::now(), 1_000), 0);

        // Status JSON exposes daily budget and 24h usage.
        let status: serde_json::Value = serde_json::from_str(&runner.status_json().await).expect("status json");
        assert_eq!(status["api_daily_budget"], 1_000);
        assert_eq!(status["tokens_used_24h"], 1_200);
        assert_eq!(status["tokens_remaining_24h"], 0);
    });
}

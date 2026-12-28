use super::{AmbientRunnerHandle, configured_model};
use crate::ambient::{Priority, ScheduleTarget, ScheduledItem};
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::session::Session;
use anyhow::Result;
use async_stream::stream;
use async_trait::async_trait;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex as StdMutex};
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

    fn unset(key: &'static str) -> Self {
        let prev = std::env::var_os(key);
        crate::env::remove_var(key);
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
    advertised_tools: Arc<StdMutex<Vec<Vec<String>>>>,
}

impl StreamingTestProvider {
    fn queue_response(&self, events: Vec<StreamEvent>) {
        self.responses.lock().unwrap().push_back(events);
    }

    fn first_tool_names(&self) -> Vec<String> {
        self.advertised_tools
            .lock()
            .unwrap()
            .first()
            .cloned()
            .unwrap_or_default()
    }
}

#[async_trait]
impl Provider for StreamingTestProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        self.advertised_tools
            .lock()
            .unwrap()
            .push(tools.iter().map(|tool| tool.name.clone()).collect());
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
fn a_cycle_ends_when_the_daily_budget_is_used_up() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("isolated home");
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    std::fs::write(temp.path().join("config.toml"), "[ambient]\napi_daily_budget = 1000\n").expect("config");
    crate::config::invalidate_config_cache();
    let answers = StreamingTestProvider::default();
    for _ in 0..3 {
        answers.queue_response(vec![
            StreamEvent::TextDelta("Nothing to do.".to_string()),
            StreamEvent::TokenUsage {
                input_tokens: Some(900),
                output_tokens: Some(200),
                cache_read_input_tokens: None,
                cache_creation_input_tokens: None,
            },
            StreamEvent::MessageEnd { stop_reason: None },
        ]);
    }
    let provider: Arc<dyn Provider> = Arc::new(answers.clone());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    let result = runtime.block_on(runner.run_cycle(&provider)).expect("a cycle");
    // The first answer used it up, so the continuation was never sent.
    assert!(
        result.summary.contains("daily budget of 1000 tokens (1100 used"),
        "{}",
        result.summary
    );
    assert!(matches!(result.status, crate::ambient::CycleStatus::Interrupted));
    assert_eq!(answers.responses.lock().unwrap().len(), 2);
    let stop = super::daily_stop().expect("no next cycle either");
    assert!(stop.until > horon_agent_time::Timestamp::now());
    crate::config::invalidate_config_cache();
}

#[test]
fn daily_budget_usd_refuses_unpriced_remote_route_upfront() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("isolated home");
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    std::fs::write(temp.path().join("config.toml"), "[ambient]\ndaily_budget_usd = 1.0\n").expect("config");
    crate::config::invalidate_config_cache();
    let answers = StreamingTestProvider::default();
    answers.queue_response(vec![
        StreamEvent::TextDelta("should never run".to_string()),
        StreamEvent::MessageEnd { stop_reason: None },
    ]);
    let provider: Arc<dyn Provider> = Arc::new(answers.clone());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    let error = runtime
        .block_on(runner.run_cycle(&provider))
        .expect_err("unpriced remote route must refuse before attempt 1");
    let msg = format!("{error:#}");
    assert!(msg.contains("daily_budget_usd"), "{msg}");
    assert!(msg.contains("has no known pricing"), "{msg}");
    assert_eq!(answers.responses.lock().unwrap().len(), 1, "no model call sent");
    crate::config::invalidate_config_cache();
}

#[test]
fn cached_tokens_are_not_double_counted_on_inclusive_wires() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("isolated home");
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    std::fs::write(
        temp.path().join("config.toml"),
        "[providers.oai]\ntype = \"openai-compatible\"\nbase_url = \"https://api.example.com/v1\"\n\
         [providers.gem]\ntype = \"gemini-compatible\"\nbase_url = \"https://gem.example.com/v1\"\n\
         [providers.ant]\ntype = \"anthropic-compatible\"\nbase_url = \"https://ant.example.com/v1\"\n",
    )
    .expect("config");
    crate::config::invalidate_config_cache();

    assert_eq!(
        crate::agent::provider::billed_usage_tokens("openai-compatible:oai", Some("oai"), 1000, 100, 800, 0),
        1100
    );
    assert_eq!(
        crate::agent::provider::billed_usage_tokens("openai-compatible:gem", Some("gem"), 1000, 100, 800, 0),
        1100
    );
    assert_eq!(
        crate::agent::provider::billed_usage_tokens("openai:api-key", None, 1000, 100, 800, 0),
        1100
    );
    assert_eq!(
        crate::agent::provider::billed_usage_tokens("openai-compatible:ant", Some("ant"), 200, 100, 800, 50),
        1150
    );
    assert_eq!(
        crate::agent::provider::billed_usage_tokens("openai-compatible:ant", Some("ant"), 1000, 100, 500, 0),
        1600
    );
    crate::config::invalidate_config_cache();
}

#[test]
fn trigger_persists_idle_and_secs_until_wake_ignores_past_wakes() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("isolated home");
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    let now = horon_agent_time::Timestamp::now();

    let future = crate::ambient::AmbientStatus::Scheduled {
        next_wake: now + horon_agent_time::Duration::minutes(30),
    };
    let secs = super::secs_until_wake(&future).expect("future wake returns seconds");
    assert!((1795..=1805).contains(&secs), "expected ~30m, got {secs}");

    let past = crate::ambient::AmbientStatus::Scheduled {
        next_wake: now - horon_agent_time::Duration::seconds(10),
    };
    assert_eq!(super::secs_until_wake(&past), None, "past wake must not spin at 1s");

    let saved = crate::ambient::AmbientState {
        status: future.clone(),
        ..Default::default()
    };
    saved.save().expect("save scheduled state");

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    runtime.block_on(async {
        runner.inner.state.write().await.status = future;
        runner.trigger().await;
    });
    let reloaded = crate::ambient::AmbientState::load().expect("reload state");
    assert!(
        matches!(reloaded.status, crate::ambient::AmbientStatus::Idle),
        "trigger must persist Idle to disk, got {:?}",
        reloaded.status
    );
}

struct FailingTestProvider;

#[async_trait]
impl Provider for FailingTestProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Err(anyhow::anyhow!("upstream HTTP 503 service unavailable"))
    }

    fn name(&self) -> &str {
        "failing-test"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(FailingTestProvider)
    }
}

#[test]
fn provider_errors_on_all_attempts_fail_the_cycle_without_dropping_due_tasks() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("isolated home");
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    crate::config::invalidate_config_cache();

    let mut mgr = crate::ambient::AmbientManager::new().expect("manager");
    let due_id = mgr
        .schedule(crate::ambient::ScheduleRequest {
            wake_in_minutes: None,
            wake_at: Some(horon_agent_time::Timestamp::now() - horon_agent_time::Duration::minutes(2)),
            context: "keep me queued on provider failure".into(),
            priority: Priority::Normal,
            target: ScheduleTarget::Ambient,
            created_by_session: "s".into(),
            working_dir: None,
            task_description: None,
            relevant_files: Vec::new(),
            git_branch: None,
            additional_context: None,
            repeat: None,
        })
        .expect("schedule due task");

    let provider: Arc<dyn Provider> = Arc::new(FailingTestProvider);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    let error = runtime
        .block_on(runner.run_cycle(&provider))
        .expect_err("all attempts failing must return Err rather than forced Incomplete");
    assert!(format!("{error:#}").contains("503"), "{error:#}");

    let reloaded = crate::ambient::AmbientManager::new().expect("reload manager");
    assert!(
        reloaded.queue().items().iter().any(|item| item.id == due_id),
        "due task must remain queued after a failing cycle"
    );
    crate::config::invalidate_config_cache();
}

/// The default `core` tool profile lists none of the tools a cycle ends with,
/// yet ambient cycles advertise them eagerly while still honoring explicit
/// `[tools] disabled`, `[tools.load_mode] = "off"`, and `profile = "none"`.
#[test]
fn a_cycle_can_ask_for_its_next_wake_and_end() {
    let _guard = crate::storage::lock_test_env();
    let _profile_env = EnvVarGuard::unset("HORON_AGENT_TOOL_PROFILE");
    let temp = tempfile::tempdir().expect("isolated home");
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    std::fs::write(temp.path().join("config.toml"), "[tools]\nprofile = \"core\"\n").expect("config");
    crate::config::invalidate_config_cache();
    let answers = StreamingTestProvider::default();
    for (id, name, input) in [
        (
            "1",
            "schedule_ambient",
            r#"{"wake_in_minutes": 20, "context": "look again"}"#,
        ),
        (
            "2",
            "end_ambient_cycle",
            r#"{"summary": "tidied up", "memories_modified": 0, "compactions": 0}"#,
        ),
    ] {
        answers.queue_response(vec![
            StreamEvent::ToolUseStart {
                id: id.to_string(),
                name: name.to_string(),
            },
            StreamEvent::ToolInputDelta(input.to_string()),
            StreamEvent::ToolUseEnd,
            StreamEvent::MessageEnd {
                stop_reason: Some("tool_use".to_string()),
            },
        ]);
    }
    let provider: Arc<dyn Provider> = Arc::new(answers.clone());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let runner = AmbientRunnerHandle::new(Arc::new(crate::safety::SafetySystem::new()));
    let result = runtime.block_on(runner.run_cycle(&provider)).expect("the cycle runs");
    assert_eq!(result.summary, "tidied up");
    let seen = answers.first_tool_names();
    for required in crate::tool::ambient::AMBIENT_TOOLS {
        assert!(
            seen.iter().any(|name| name == required),
            "expected {required} advertised eagerly under core profile: {seen:?}"
        );
    }
    let queue = crate::ambient::AmbientManager::new().expect("the queue");
    assert_eq!(queue.queue().items()[0].context, "look again");

    // Explicit restrictions (disabled, load_mode = "off", profile = "none") must win.
    let run_with_config = |toml_body: &str| -> Vec<String> {
        std::fs::write(temp.path().join("config.toml"), toml_body).expect("config");
        crate::config::invalidate_config_cache();
        let probe = StreamingTestProvider::default();
        for _ in 0..2 {
            probe.queue_response(vec![
                StreamEvent::TextDelta("done".to_string()),
                StreamEvent::MessageEnd { stop_reason: None },
            ]);
        }
        let provider: Arc<dyn Provider> = Arc::new(probe.clone());
        let _ = runtime.block_on(runner.run_cycle(&provider)).expect("cycle finishes");
        probe.first_tool_names()
    };

    let restricted = run_with_config(
        "[tools]\nprofile = \"core\"\ndisabled = [\"schedule_ambient\"]\n\
         [tools.load_mode]\nrequest_permission = \"off\"\n",
    );
    assert!(
        restricted.iter().any(|name| name == "end_ambient_cycle"),
        "unrestricted ambient tool stays eager: {restricted:?}"
    );
    assert!(
        !restricted.iter().any(|name| name == "schedule_ambient"),
        "disabled ambient tool must stay hidden: {restricted:?}"
    );
    assert!(
        !restricted.iter().any(|name| name == "request_permission"),
        "load_mode=off ambient tool must stay hidden: {restricted:?}"
    );

    let none_profile = run_with_config("[tools]\nprofile = \"none\"\n");
    for tool_name in crate::tool::ambient::AMBIENT_TOOLS {
        assert!(
            !none_profile.iter().any(|name| name == tool_name),
            "profile=none must stay empty, found {tool_name}: {none_profile:?}"
        );
    }
    crate::config::invalidate_config_cache();
}

/// A cycle is only told to do what its tools and the settings let it do.
#[test]
fn the_instructions_follow_the_scope_of_the_cycle() {
    use crate::ambient::{
        AmbientState, CycleScope, ResourceBudget, build_ambient_system_prompt, gather_memory_graph_health,
    };
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("isolated home");
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    let state = AmbientState::default();
    let budget = ResourceBudget {
        provider: "test".into(),
        tokens_remaining_desc: "unknown".into(),
        window_resets_desc: "unknown".into(),
        user_usage_rate_desc: "unknown".into(),
        cycle_budget_desc: "stay under 50k tokens".into(),
    };
    let narrow = build_ambient_system_prompt(
        &state,
        &[],
        &CycleScope {
            graph_health: None,
            proactive_branch_prefix: None,
        },
        &[],
        &[],
        &budget,
        0,
    );
    assert!(!narrow.contains("## Memory Graph Health"), "{narrow}");
    assert!(!narrow.contains("`memory`") && !narrow.contains("Garden"), "{narrow}");
    assert!(narrow.contains("proactive work off"), "{narrow}");
    let health = gather_memory_graph_health(&crate::memory::MemoryManager::new());
    let wide = build_ambient_system_prompt(
        &state,
        &[],
        &CycleScope {
            graph_health: Some(health),
            proactive_branch_prefix: Some("bot/".to_string()),
        },
        &[],
        &[],
        &budget,
        0,
    );
    assert!(wide.contains("## Memory Graph Health"), "{wide}");
    assert!(
        wide.contains("2. Garden") && wide.contains("3. Scout") && wide.contains("`bot/<topic>`"),
        "{wide}"
    );
}

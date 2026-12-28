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
}

impl StreamingTestProvider {
    fn queue_response(&self, events: Vec<StreamEvent>) {
        self.responses.lock().unwrap().push_back(events);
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

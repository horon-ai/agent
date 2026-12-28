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

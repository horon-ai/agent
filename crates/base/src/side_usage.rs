//! Tokens of the requests no conversation holds: summaries, titles, memory and
//! the judges.
//!
//! A turn's usage is stored with its message. These requests have no message, so
//! each one adds a line here, and `horon stats` counts them with the turns.

use horon_agent_provider_core::{Provider, SimpleCompletionUsage};
use serde_json::json;
use std::path::{Path, PathBuf};

/// Where `home` keeps the lines.
pub fn path(home: &Path) -> PathBuf {
    home.join("side-usage.jsonl")
}

/// Add one answered request. A line that cannot be written is logged and never
/// fails the request it is about.
pub fn record(provider: &dyn Provider, usage: &SimpleCompletionUsage) {
    #[cfg(any(test, feature = "test-support"))]
    if !crate::storage::running_with_sandboxed_home() {
        return;
    }
    let line = json!({
        "at": horon_agent_time::Timestamp::now().to_rfc3339(),
        "provider": provider.session_provider_key().unwrap_or_else(|| provider.name().to_string()),
        "model": provider.model(),
        "input_tokens": usage.input_tokens,
        "output_tokens": usage.output_tokens,
        "cache_read_input_tokens": usage.cache_read_input_tokens,
        "cache_creation_input_tokens": usage.cache_creation_input_tokens,
    });
    let written =
        crate::storage::horon_agent_dir().and_then(|home| crate::storage::append_json_line_fast(&path(&home), &line));
    if let Err(error) = written {
        crate::logging::event_rate_limited(
            crate::logging::LogLevel::Warn,
            "side_usage_not_written",
            std::time::Duration::from_secs(600),
            "SIDE_USAGE_NOT_WRITTEN",
            vec![("error", error.to_string())],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use horon_agent_message_types::{Message, ToolDefinition};
    use horon_agent_provider_core::EventStream;
    use std::sync::Arc;

    struct StubProvider;

    #[async_trait]
    impl Provider for StubProvider {
        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<EventStream> {
            anyhow::bail!("unused")
        }

        fn name(&self) -> &str {
            "stub"
        }

        fn session_provider_key(&self) -> Option<String> {
            Some("main-profile".to_string())
        }

        fn model(&self) -> String {
            "summary-model".to_string()
        }

        fn fork(&self) -> Arc<dyn Provider> {
            Arc::new(Self)
        }
    }

    #[test]
    fn record_writes_a_line_only_when_home_is_sandboxed() {
        let _lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("tempdir");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());

        record(
            &StubProvider,
            &SimpleCompletionUsage {
                input_tokens: Some(120),
                output_tokens: Some(34),
                cache_read_input_tokens: Some(50),
                cache_creation_input_tokens: None,
            },
        );

        match previous {
            Some(prev) => crate::env::set_var("HORON_HOME", prev),
            None => crate::env::remove_var("HORON_HOME"),
        }

        let raw = std::fs::read_to_string(path(home.path())).expect("side-usage file written");
        let entry: serde_json::Value = serde_json::from_str(raw.trim()).expect("valid json line");
        assert_eq!(entry["provider"], "main-profile");
        assert_eq!(entry["model"], "summary-model");
        assert_eq!(entry["input_tokens"], 120);
        assert_eq!(entry["output_tokens"], 34);
        assert_eq!(entry["cache_read_input_tokens"], 50);
        assert!(entry["cache_creation_input_tokens"].is_null());
        assert!(entry["at"].as_str().is_some_and(|ts| !ts.is_empty()));
    }
}

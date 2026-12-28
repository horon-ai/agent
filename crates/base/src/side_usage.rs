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

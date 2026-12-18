//! Tests for the allow-listed daemon settings report.
//!
//! Each test supplies its own config, file layer, environment and launch
//! record: the process's own would make a row pass for a reason the test did
//! not name.

use super::*;
use crate::config::Config;

/// A config with distinctive non-default values, so a row that fell back to a
/// default would be visible rather than plausible.
fn distinctive_config() -> Config {
    let mut config = Config::default();
    config.provider.openai_reasoning_effort = Some("high".into());
    config.provider.stream_idle_timeout_secs = 240;
    config.provider.max_retries = 3;
    config.tools.profile = "full".into();
    config
}

fn no_env(_: &str) -> Option<String> {
    None
}

fn no_launch(_: &str) -> Option<LaunchOrigin> {
    None
}

#[test]
fn the_report_holds_only_allow_listed_keys() {
    let rows = report(&distinctive_config(), None, no_env, no_launch);
    let keys: Vec<&str> = rows.iter().map(|row| row.key.as_str()).collect();
    let allowed: Vec<&str> = SPECS
        .iter()
        .map(|spec| spec.key)
        .chain(crate::memory_settings::MEMORY_SETTINGS.iter().map(|spec| spec.key))
        .collect();
    assert_eq!(keys, allowed, "the report is the allow-list, in its order");
    for forbidden in [
        "provider.api_key_env",
        "hindsight.api_url",
        "hindsight.api_token",
        "hindsight.project_ids",
        "mnemopi.db_path",
        "mnemopi.embedding_api_key",
        "mnemopi.llm_api_key",
        "providers",
        "stream_rules",
        "hooks",
        "mcp",
        "desktop",
    ] {
        assert!(
            !keys.iter().any(|key| key.starts_with(forbidden)),
            "`{forbidden}` must never be reported"
        );
    }
}

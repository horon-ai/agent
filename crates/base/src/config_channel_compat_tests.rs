//! Compatibility tests for settings that no longer exist.

use super::Config;
use crate::config::SwarmSpawnMode;

/// `[notifications]`, the native provider-search switches, the inline swarm
/// gallery layout, and the Copilot premium / model-picker provider keys are
/// gone. Unknown keys are ignored, so an older file must still load and keep
/// every surviving setting.
#[test]
fn removed_sections_and_keys_still_load_config() {
    let config: Config = toml::from_str(
        r#"
[notifications]
turn_complete = true
turn_complete_min_secs = 60
turn_complete_sound = "Glass"

[websearch]
engine = "bing"
prefer_native = true
native_max_uses = 5
native_allowed_domains = ["docs.rs"]
native_blocked_domains = ["example.com"]
native_anthropic_tool_version = "web_search_20250305"

[agents]
swarm_spawn_mode = "visible"
swarm_gallery_max_pct = 40
swarm_strip_layout = "horizontal"

[provider]
copilot_premium = "zero"
model_picker_providers = ["openrouter"]
default_model = "kept-model"
"#,
    )
    .expect("removed sections and keys must not break config");

    assert_eq!(config.websearch.engine, super::WebSearchEngine::Bing);
    assert_eq!(config.agents.swarm_spawn_mode, SwarmSpawnMode::Inline);
    assert_eq!(config.provider.default_model.as_deref(), Some("kept-model"));
}

use std::sync::Arc;

use anyhow::Result;
use serde_json::json;

use super::execute;
use crate::agent::Agent;
use crate::config::Config;

struct NoInferenceProvider;

#[async_trait::async_trait]
impl crate::provider::Provider for NoInferenceProvider {
    async fn complete(
        &self,
        _: &[crate::message::Message],
        _: &[crate::message::ToolDefinition],
        _: &str,
        _: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        panic!("Runtime commands must never invoke a provider");
    }
    fn name(&self) -> &str {
        "test"
    }
    fn model(&self) -> String {
        "current-model".to_string()
    }
    fn fork(&self) -> Arc<dyn crate::provider::Provider> {
        Arc::new(Self)
    }
}

/// Restores `HORON_HOME` when dropped.
struct Home(Option<std::ffi::OsString>);

impl Drop for Home {
    fn drop(&mut self) {
        match self.0.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        Config::invalidate_cache();
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn saving_keeps_the_current_choices_and_default_and_delete_manage_them() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::TempDir::new().unwrap();
    let _restore = Home(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    std::fs::write(
        home.path().join("config.toml"),
        "[subagents.worker]\nmodel = \"worker-model\"\neffort = \"low\"\n",
    )
    .unwrap();
    Config::invalidate_cache();
    let provider: Arc<dyn crate::provider::Provider> = Arc::new(NoInferenceProvider);
    let registry = crate::tool::Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider, registry);
    let run = |agent: &mut Agent, line: &str| {
        let words: Vec<String> = line.split_whitespace().map(str::to_string).collect();
        execute(agent, &words)
    };

    run(&mut agent, "save mine").unwrap();
    let saved = Config::load().model_presets["mine"].clone();
    assert_eq!(saved.model.as_deref(), Some("current-model"));
    assert_eq!(saved.subagents["worker"].model.as_deref(), Some("worker-model"));
    assert_eq!(saved.subagents["worker"].effort.as_deref(), Some("low"));
    assert_eq!(run(&mut agent, "list").unwrap().0["active"], "mine");

    // A name on its own is `apply <name>`.
    let shown = |result: anyhow::Result<_>| format!("{result:?}");
    let applied = shown(run(&mut agent, "apply mine"));
    assert_eq!(shown(run(&mut agent, "mine")), applied);
    let unknown = shown(run(&mut agent, "ghost"));
    assert!(unknown.contains("Unknown model preset: ghost"), "{unknown}");
    assert!(shown(run(&mut agent, "apply")).contains("Usage: /modelpreset"));

    run(&mut agent, "default mine").unwrap();
    assert_eq!(Config::load().agents.model_preset.as_deref(), Some("mine"));
    assert!(run(&mut agent, "default ghost").is_err());
    assert!(run(&mut agent, "save Not/Valid").is_err());

    // A delete that cannot be written leaves the session on its preset.
    let path = home.path().join("config.toml");
    let written = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, "[model_presets.mine\n").unwrap();
    Config::invalidate_cache();
    assert!(run(&mut agent, "delete mine").is_err());
    assert_eq!(agent.model_preset_name().as_deref(), Some("mine"));
    std::fs::write(&path, written).unwrap();
    Config::invalidate_cache();

    run(&mut agent, "delete mine").unwrap();
    let config = Config::load();
    assert!(config.model_presets.is_empty());
    assert_eq!(config.agents.model_preset, None);
    assert_eq!(
        run(&mut agent, "list").unwrap().0,
        json!({"presets": [], "active": null, "default": null})
    );
}

use super::*;
use crate::config::CORE_TOOL_PROFILE;

#[path = "task.rs"]
mod task;

pub(super) struct ProfileEnv {
    _home: tempfile::TempDir,
    previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl ProfileEnv {
    pub(super) fn new(profile: &str, config_toml: Option<&str>) -> Self {
        let previous = [
            "HORON_HOME",
            "HORON_AGENT_TOOL_PROFILE",
            "HORON_AGENT_TOOLS",
            "HORON_AGENT_MEMORY_BACKEND",
            "OMP_MEMORY_BACKEND",
            "HORON_AGENT_MEMORY_ENABLED",
        ]
        .into_iter()
        .map(|key| (key, std::env::var_os(key)))
        .collect();
        let home = tempfile::tempdir().expect("temp home");
        crate::env::set_var("HORON_HOME", home.path());
        crate::env::set_var("HORON_AGENT_TOOL_PROFILE", profile);
        crate::env::remove_var("HORON_AGENT_TOOLS");
        // These cases test the tool tiers of the wiki backend's `memory` tool.
        // A fresh home now defaults memory to `off`, so the surface is selected
        // explicitly here instead of relying on that default.
        crate::env::set_var("HORON_AGENT_MEMORY_BACKEND", "wiki");
        crate::env::remove_var("OMP_MEMORY_BACKEND");
        crate::env::set_var("HORON_AGENT_MEMORY_ENABLED", "true");
        if let Some(config) = config_toml {
            std::fs::write(home.path().join("config.toml"), config).expect("write config.toml");
        }
        crate::config::Config::invalidate_cache();
        Self { _home: home, previous }
    }
}

impl Drop for ProfileEnv {
    fn drop(&mut self) {
        for (key, value) in self.previous.drain(..) {
            if let Some(value) = value {
                crate::env::set_var(key, value);
            } else {
                crate::env::remove_var(key);
            }
        }
        crate::config::Config::invalidate_cache();
    }
}

pub(super) async fn agent_with_mcp_management_tool() -> Agent {
    let provider: Arc<dyn Provider> = Arc::new(NativeAutoCompactionProvider);
    let registry = Registry::new(provider.clone()).await;
    registry
        .register(
            "mcp".to_string(),
            Arc::new(FakeMcpTool {
                name: "mcp".to_string(),
            }) as Arc<dyn crate::tool::Tool>,
        )
        .await;
    Agent::new(provider, registry)
}

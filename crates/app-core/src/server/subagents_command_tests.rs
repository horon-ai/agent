use std::sync::Arc;

use anyhow::Result;
use serde_json::Value;

use super::execute;
use crate::agent::Agent;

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
    fn fork(&self) -> Arc<dyn crate::provider::Provider> {
        Arc::new(Self)
    }
}

/// Points `HORON_HOME` at a temp directory and restores it when dropped.
struct Sandbox {
    home: tempfile::TempDir,
    old_home: Option<std::ffi::OsString>,
}

impl Sandbox {
    fn new() -> Self {
        let home = tempfile::TempDir::new().unwrap();
        let old_home = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        Self { home, old_home }
    }

    async fn agent(&self) -> Agent {
        let provider: Arc<dyn crate::provider::Provider> = Arc::new(NoInferenceProvider);
        let registry = crate::tool::Registry::new(provider.clone()).await;
        Agent::new_with_initial_working_dir(provider, registry, self.home.path().to_str())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        match &self.old_home {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_string).collect()
}

fn run(agent: &mut Agent, line: &str) -> Result<(Value, String)> {
    execute(agent, &words(line))
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn create_edit_and_rename_move_one_definition_file() {
    let _lock = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    let mut agent = sandbox.agent().await;
    let agents = sandbox.home.path().join("agents");

    let (data, _) = run(&mut agent, "create notes-keeper Keeps notes").unwrap();
    assert_eq!(data["name"], "notes-keeper");
    assert_eq!(data["description"], "Keeps notes");
    assert_eq!(data["source"], "user");
    assert_eq!(data["builtin"], false);

    let (data, message) = run(&mut agent, "edit notes-keeper prompt Keep notes short").unwrap();
    assert_eq!(data["prompt"], "Keep notes short");
    assert!(message.contains("Keep notes short"), "{message}");
    let file = std::fs::read_to_string(agents.join("notes-keeper.md")).unwrap();
    assert!(file.contains("Keep notes short"), "{file}");

    run(&mut agent, "edit notes-keeper tools read,grep").unwrap();
    let (data, _) = run(&mut agent, "show notes-keeper").unwrap();
    assert_eq!(data["tools"], serde_json::json!(["read", "grep"]));

    let (data, _) = run(&mut agent, "rename notes-keeper notes").unwrap();
    assert_eq!(data["name"], "notes");
    assert!(!agents.join("notes-keeper.md").exists());
    let moved = std::fs::read_to_string(agents.join("notes.md")).unwrap();
    assert!(moved.contains("Keep notes short"), "{moved}");

    let (data, _) = run(&mut agent, "delete notes").unwrap();
    assert_eq!(data["deleted"], "notes");
    assert!(!agents.join("notes.md").exists());
}

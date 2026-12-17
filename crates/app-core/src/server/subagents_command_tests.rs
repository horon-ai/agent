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

    fn config(&self) -> std::path::PathBuf {
        self.home.path().join("config.toml")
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

fn entry<'a>(data: &'a Value, name: &str) -> &'a Value {
    data["subagents"]
        .as_array()
        .and_then(|entries| entries.iter().find(|entry| entry["name"] == name))
        .unwrap_or_else(|| panic!("no entry named {name} in {data}"))
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn list_names_the_eight_built_in_roles_with_the_setting_that_chose_the_model() {
    let _lock = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    let mut agent = sandbox.agent().await;

    let (data, message) = run(&mut agent, "").unwrap();
    let names: Vec<&str> = data["subagents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect();
    for expected in [
        "default",
        "memory",
        "plan",
        "reviewer",
        "scout",
        "security-reviewer",
        "tiny",
        "worker",
    ] {
        assert!(names.contains(&expected), "{expected} missing from {names:?}");
        assert!(message.contains(expected), "{expected} missing from {message}");
    }
    assert_eq!(data["defaults"]["model"], Value::Null);

    run(&mut agent, "set worker model m").unwrap();
    let written = std::fs::read_to_string(sandbox.config()).unwrap();
    assert!(written.contains("[subagents.worker]"), "{written}");
    assert!(written.contains("model = \"m\""), "{written}");

    let (data, message) = run(&mut agent, "list").unwrap();
    let worker = entry(&data, "worker");
    assert_eq!(worker["model"], "m");
    assert_eq!(worker["model_from"], "subagent setting");
    assert!(message.contains("m (subagent setting)"), "{message}");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn default_clears_a_stored_setting_and_all_sets_the_shared_default() {
    let _lock = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    let mut agent = sandbox.agent().await;

    run(&mut agent, "set worker effort high").unwrap();
    let (data, _) = run(&mut agent, "set worker effort default").unwrap();
    assert_eq!(data["effort"], Value::Null);
    assert_eq!(data["effort_from"], "parent");

    let (data, _) = run(&mut agent, "set all model shared-model").unwrap();
    assert_eq!(data["defaults"]["model"], "shared-model");
    assert_eq!(entry(&data, "scout")["model_from"], "task default");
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

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn editing_a_built_in_shadows_it_and_reset_restores_it() {
    let _lock = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    let mut agent = sandbox.agent().await;
    let shadow = sandbox.home.path().join("agents").join("scout.md");

    run(&mut agent, "edit scout description Looks around fast").unwrap();
    assert!(shadow.is_file());
    let (data, _) = run(&mut agent, "show scout").unwrap();
    assert_eq!(data["description"], "Looks around fast");
    assert_eq!(data["source"], "user");

    run(&mut agent, "reset scout").unwrap();
    assert!(!shadow.exists());
    let (data, _) = run(&mut agent, "show scout").unwrap();
    assert_eq!(data["source"], "bundled");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn deleting_a_built_in_points_at_reset() {
    let _lock = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    let mut agent = sandbox.agent().await;

    let error = run(&mut agent, "delete reviewer").unwrap_err().to_string();
    assert!(error.contains("built-in") && error.contains("reset"), "{error}");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn an_unknown_subagent_is_named_and_leaves_the_config_alone() {
    let _lock = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    let mut agent = sandbox.agent().await;
    let before = "[agents]\ntask_max_concurrency = 3\n";
    std::fs::write(sandbox.config(), before).unwrap();

    let error = run(&mut agent, "set nope model m").unwrap_err().to_string();
    assert!(error.contains("Unknown subagent 'nope'"), "{error}");
    assert!(error.contains("worker"), "the known roles are named: {error}");
    assert_eq!(std::fs::read_to_string(sandbox.config()).unwrap(), before);

    let error = run(&mut agent, "frobnicate").unwrap_err().to_string();
    assert!(error.starts_with("Usage: /subagents"), "{error}");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_change_reaches_the_roster_the_next_request_names() {
    let _lock = crate::storage::lock_test_env();
    let sandbox = Sandbox::new();
    let mut agent = sandbox.agent().await;
    let roster = |context: Value| context["system_prompt"]["static"].as_str().unwrap().to_string();

    let before = roster(agent.debug_context().await);
    assert!(!before.contains("notes-keeper"), "{before}");

    run(&mut agent, "create notes-keeper Keeps notes").unwrap();
    let after = roster(agent.debug_context().await);
    assert!(after.contains("- Custom roles: notes-keeper (Keeps notes)."), "{after}");

    run(&mut agent, "delete notes-keeper").unwrap();
    let gone = roster(agent.debug_context().await);
    assert!(!gone.contains("notes-keeper"), "{gone}");
}

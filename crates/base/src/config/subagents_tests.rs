//! `[subagents.<name>]` and `[agents] task_model/task_effort`: loading, writing
//! and strict checking.

use super::Config;

struct HomeEnvGuard {
    previous: Option<std::ffi::OsString>,
    _home: tempfile::TempDir,
}

impl HomeEnvGuard {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("tempdir");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        Config::invalidate_cache();
        Self { previous, _home: home }
    }
}

impl Drop for HomeEnvGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
        Config::invalidate_cache();
    }
}

fn loaded() -> Config {
    Config::load_strict().expect("config loads")
}

#[test]
fn a_bad_subagent_entry_keeps_every_other_setting() {
    let config: Config = toml::from_str(
        "[agents]\ntask_max_concurrency = 3\ntask_effort = \"low\"\n\n\
         [subagents]\nbroken = \"x\"\nworker = 5\n\n\
         [subagents.plan]\nmodel = \"plan-model\"\neffort = \"high\"\n\n\
         [subagents.typed]\nmodel = 7\n",
    )
    .expect("a bad [subagents] entry must not fail the whole config");

    assert_eq!(config.agents.task_max_concurrency, 3);
    assert_eq!(config.agents.task_effort.as_deref(), Some("low"));
    let plan = &config.subagents["plan"];
    assert_eq!(plan.model.as_deref(), Some("plan-model"));
    assert_eq!(plan.effort.as_deref(), Some("high"));
    assert_eq!(config.subagents.len(), 1, "{:?}", config.subagents);
}

#[test]
fn a_subagent_setting_survives_a_reload_and_clearing_both_values_removes_it() {
    let _lock = crate::storage::lock_test_env();
    let _home = HomeEnvGuard::new();

    Config::set_subagent_setting("worker", Some("worker-model"), Some("high")).unwrap();
    Config::set_subagent_setting("tiny", None, Some("low")).unwrap();
    let config = loaded();
    assert_eq!(config.subagents["worker"].model.as_deref(), Some("worker-model"));
    assert_eq!(config.subagents["worker"].effort.as_deref(), Some("high"));
    assert_eq!(config.subagents["tiny"].model, None);

    Config::set_subagent_setting("worker", None, None).unwrap();
    let text = std::fs::read_to_string(Config::path().unwrap()).unwrap();
    assert!(!text.contains("[subagents.worker]"), "{text}");
    assert!(text.contains("[subagents.tiny]"), "{text}");
}

#[test]
fn renaming_a_subagent_setting_moves_its_table() {
    let _lock = crate::storage::lock_test_env();
    let _home = HomeEnvGuard::new();

    Config::set_subagent_setting("notes", Some("notes-model"), None).unwrap();
    Config::rename_subagent_setting("notes", "keeper").unwrap();
    let config = loaded();
    assert!(!config.subagents.contains_key("notes"));
    assert_eq!(config.subagents["keeper"].model.as_deref(), Some("notes-model"));
}

#[test]
fn task_defaults_are_written_and_cleared() {
    let _lock = crate::storage::lock_test_env();
    let _home = HomeEnvGuard::new();

    Config::set_task_defaults(Some("role:aux"), Some("medium")).unwrap();
    let config = loaded();
    assert_eq!(config.agents.task_model.as_deref(), Some("role:aux"));
    assert_eq!(config.agents.task_effort.as_deref(), Some("medium"));

    Config::set_task_defaults(None, None).unwrap();
    let config = loaded();
    assert_eq!(config.agents.task_model, None);
    assert_eq!(config.agents.task_effort, None);
}

#[test]
fn strict_check_accepts_subagent_keys_and_reports_unknown_ones() {
    let _lock = crate::storage::lock_test_env();
    let _home = HomeEnvGuard::new();
    let path = Config::path().unwrap();

    std::fs::write(
        &path,
        "[agents]\ntask_model = \"inherit\"\ntask_effort = \"low\"\n\n[subagents.worker]\nmodel = \"m\"\neffort = \"high\"\n",
    )
    .unwrap();
    Config::check_strict().expect("subagent keys are known");

    std::fs::write(
        &path,
        "[subagents]\nloose = 1\n\n[subagents.worker]\ncolour = \"red\"\neffort = 3\n",
    )
    .unwrap();
    let error = Config::check_strict().expect_err("bad subagent entries must be reported");
    let message = error.to_string();
    for key in ["subagents.loose", "subagents.worker.colour", "subagents.worker.effort"] {
        assert!(message.contains(key), "{key} missing from: {message}");
    }
}

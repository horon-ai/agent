use super::*;
use crate::cli::args::{Args, Command};
use crate::config::Config;

/// A temporary `HORON_HOME` without a persona environment override; the
/// previous home comes back and the config cache is dropped on exit.
struct Home {
    dir: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl Home {
    fn new() -> Self {
        let previous = std::env::var_os("HORON_HOME");
        let dir = tempfile::tempdir().expect("temp home");
        crate::env::set_var("HORON_HOME", dir.path());
        crate::env::remove_var("HORON_AGENT_PERSONA");
        Config::invalidate_cache();
        Self { dir, previous }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        Config::invalidate_cache();
    }
}

/// Parse `horon-agent persona ...` the way the binary does, then run it.
fn persona(argv: &[&str], working_dir: &Path) -> Result<String> {
    let args =
        <Args as clap::Parser>::try_parse_from(["horon-agent", "persona"].into_iter().chain(argv.iter().copied()))
            .expect("parse persona command");
    let Some(Command::Persona { command }) = args.command else {
        panic!("not a persona command: {argv:?}");
    };
    execute(&command, Some(working_dir))
}

fn json(argv: &[&str], working_dir: &Path) -> serde_json::Value {
    serde_json::from_str(&persona(argv, working_dir).expect("command succeeds")).expect("valid JSON")
}

#[test]
fn persona_cli_round_trip_new_set_use_show_reset_delete() {
    let _guard = crate::storage::lock_test_env();
    let home = Home::new();
    let cwd = tempfile::tempdir().unwrap();
    let cwd = cwd.path();

    assert!(
        persona(&["new", "mira"], cwd)
            .unwrap()
            .contains("Created persona `mira`")
    );
    persona(&["set", "mira", "korean.speech_level", "haeyo"], cwd).unwrap();
    persona(&["set", "mira", "address.user_title", "민열님"], cwd).unwrap();
    assert!(persona(&["validate", "mira"], cwd).unwrap().contains("is valid"));
    assert_eq!(
        persona(&["use", "mira"], cwd).unwrap(),
        "Default persona set to `mira`."
    );

    let shown = persona(&["show"], cwd).unwrap();
    assert!(
        shown.starts_with("Active persona: mira (source: config)\nScope: global\n"),
        "{shown}"
    );
    assert_eq!(shown.matches("Name: ").count(), 1, "{shown}");
    assert!(shown.contains("Korean speech level: 해요체"), "{shown}");
    assert!(shown.contains("Address the user as: 민열님"), "{shown}");
    let config = std::fs::read_to_string(home.dir.path().join("config.toml")).unwrap();
    assert!(
        config.contains("[persona]") && config.contains("active = \"mira\""),
        "{config}"
    );

    persona(&["reset"], cwd).unwrap();
    assert!(persona(&["show"], cwd).unwrap().starts_with("Active persona: horon"));
    persona(&["delete", "mira"], cwd).unwrap();
    assert!(!home.dir.path().join("personas/mira.toml").exists());
}

#[test]
fn persona_cli_json_lists_personas_and_shows_the_active_ones_fields() {
    let _guard = crate::storage::lock_test_env();
    let _home = Home::new();
    let cwd = tempfile::tempdir().unwrap();
    let cwd = cwd.path();

    persona(&["new", "project:repo"], cwd).unwrap();
    assert!(cwd.join(".horon/personas/repo.toml").exists());

    let list = json(&["list", "--json"], cwd);
    assert_eq!(list["active"], "horon");
    assert_eq!(list["personas"][0]["selector"], "horon");
    let repo = list["personas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["selector"] == "project:repo")
        .expect("project persona listed");
    assert_eq!(repo["scope"], "project");
    assert_eq!(repo["name"], "Repo");

    let shown = json(&["show", "project:repo", "--json"], cwd);
    assert_eq!(shown["selector"], "project:repo");
    assert_eq!(shown["persona"]["name"], "Repo");

    persona(&["new", "mira"], cwd).unwrap();
    persona(&["use", "mira"], cwd).unwrap();
    let active = json(&["show", "--json"], cwd);
    assert_eq!(active["active"], "mira");
    assert_eq!(
        active["persona"]["name"], "Mira",
        "the active persona's fields come with it"
    );
}

#[test]
fn persona_cli_set_takes_dash_leading_values_and_an_empty_value_clears_the_key() {
    let _guard = crate::storage::lock_test_env();
    let _home = Home::new();
    let cwd = tempfile::tempdir().unwrap();
    let cwd = cwd.path();
    persona(&["new", "mira"], cwd).unwrap();

    persona(&["set", "mira", "banned_phrases", "-_-, Great question!"], cwd).unwrap();
    let shown = json(&["show", "mira", "--json"], cwd);
    assert_eq!(
        shown["persona"]["banned_phrases"],
        serde_json::json!(["-_-", "Great question!"])
    );

    persona(&["set", "mira", "banned_phrases", ""], cwd).unwrap();
    let shown = json(&["show", "mira", "--json"], cwd);
    assert!(shown["persona"].get("banned_phrases").is_none(), "{shown}");
}

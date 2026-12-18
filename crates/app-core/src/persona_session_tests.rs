use super::*;
use crate::config::Config;

/// A temporary `HORON_HOME` holding `personas/mira.toml` (Korean reply
/// language) and no persona environment override. Tests that change the
/// generation hold `lock_test_env`, so no other test moves it meanwhile.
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
        let personas = dir.path().join("personas");
        std::fs::create_dir_all(&personas).unwrap();
        std::fs::write(personas.join("mira.toml"), "name = \"Mira\"\nlanguage = \"ko\"\n").unwrap();
        Config::invalidate_cache();
        Self { dir, previous }
    }

    fn set_active(&self, id: &str) {
        std::fs::write(
            self.dir.path().join("config.toml"),
            format!("[persona]\nactive = \"{id}\"\n"),
        )
        .unwrap();
        Config::invalidate_cache();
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

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_string()).collect()
}

fn session(label: &str) -> String {
    format!("persona-session-test-{label}-{}", std::process::id())
}

#[test]
fn session_selection_overrides_the_default_until_reset() {
    let _guard = crate::storage::lock_test_env();
    let home = Home::new();
    home.set_active("mira");
    let id = session("override");

    assert_eq!(command(&id, &args(&[])).unwrap().0["active"], "mira");
    let (data, text) = command(&id, &args(&["session", "horon"])).unwrap();
    assert_eq!(
        (data["active"].as_str(), data["source"].as_str()),
        (Some("horon"), Some("session"))
    );
    assert!(text.ends_with("Applies from the next turn."), "{text}");
    assert_eq!(resolve_for_session(&id, None).0.selector, "horon");

    let (data, _) = command(&id, &args(&["session", "reset"])).unwrap();
    assert_eq!(
        (data["active"].as_str(), data["source"].as_str()),
        (Some("mira"), Some("config"))
    );
    assert_eq!(resolve_for_session(&id, None).0.name, "Mira");
    forget_session(&id);
}

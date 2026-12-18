//! The persona in a running agent's prompt: a switch lands at the next turn
//! start and never mid-turn, a worker gets only the name, and a request that
//! changed nothing reads no persona file.

use super::prompt_request_bytes::without_clock;
use super::*;
use crate::persona_session;

/// A temporary `HORON_HOME` holding `personas/mira.toml` (Korean reply
/// language), with no persona or language environment override.
struct PersonaHome {
    _dir: tempfile::TempDir,
    previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl PersonaHome {
    fn new() -> Self {
        let previous = ["HORON_HOME", "HORON_AGENT_PERSONA", "HORON_AGENT_LANGUAGE"]
            .into_iter()
            .map(|key| (key, std::env::var_os(key)))
            .collect();
        let dir = tempfile::tempdir().expect("temp home");
        crate::env::set_var("HORON_HOME", dir.path());
        crate::env::remove_var("HORON_AGENT_PERSONA");
        crate::env::remove_var("HORON_AGENT_LANGUAGE");
        let personas = dir.path().join("personas");
        std::fs::create_dir_all(&personas).expect("personas dir");
        std::fs::write(personas.join("mira.toml"), "name = \"Mira\"\nlanguage = \"ko\"\n").expect("write persona");
        crate::config::Config::invalidate_cache();
        Self { _dir: dir, previous }
    }
}

impl Drop for PersonaHome {
    fn drop(&mut self) {
        for (key, value) in self.previous.drain(..) {
            match value {
                Some(value) => crate::env::set_var(key, value),
                None => crate::env::remove_var(key),
            }
        }
        crate::config::Config::invalidate_cache();
    }
}

fn static_part(agent: &Agent) -> String {
    without_clock(&agent.build_system_prompt_split(None).static_part)
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| (*word).to_string()).collect()
}

#[tokio::test]
async fn session_switch_applies_at_next_turn_and_not_mid_turn() {
    let _guard = crate::storage::lock_test_env();
    let _home = PersonaHome::new();
    let provider: Arc<dyn Provider> = Arc::new(NativeAutoCompactionProvider);
    let mut agent = Agent::new(provider, Registry::empty());
    let before = static_part(&agent);
    assert!(
        before.contains("You are Horon,") && !before.contains("# Persona"),
        "{before}"
    );

    persona_session::command(agent.session_id(), &words(&["session", "mira"])).expect("select mira");
    assert_eq!(
        static_part(&agent),
        before,
        "a running turn keeps the prefix it started with"
    );

    agent.begin_turn_state();
    let switched = static_part(&agent);
    assert!(switched.contains("You are Mira,"), "{switched}");
    assert!(switched.contains("\n\n# Persona\n\n"), "{switched}");

    persona_session::command(agent.session_id(), &words(&["session", "reset"])).expect("reset");
    agent.begin_turn_state();
    assert_eq!(static_part(&agent), before, "back to the built-in prefix byte for byte");
    persona_session::forget_session(agent.session_id());
}

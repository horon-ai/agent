//! The persona in a running agent's prompt: a switch lands at the next turn
//! start and never mid-turn, a worker gets only the name, and a request that
//! changed nothing reads no persona file.

use super::prompt_request_bytes::without_clock;
use super::*;
use crate::persona::RenderMode;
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

#[tokio::test]
async fn custom_persona_with_language_reads_nothing_on_an_unchanged_request() {
    let _guard = crate::storage::lock_test_env();
    let _counters = crate::perf::lock_perf_counters().await;
    let _home = PersonaHome::new();
    let provider: Arc<dyn Provider> = Arc::new(NativeAutoCompactionProvider);
    let mut agent = Agent::new(provider, Registry::empty());
    persona_session::command(agent.session_id(), &words(&["session", "mira"])).expect("select mira");
    agent.begin_turn_state();
    let first = static_part(&agent);
    assert!(first.contains("You are Mira,"), "{first}");
    assert_eq!(
        crate::i18n::effective_language_for_session(agent.session_id()),
        crate::config::Language::Ko,
        "the persona's language answers when the setting is auto"
    );

    let before = horon_agent_perf_counters::snapshot();
    agent.begin_turn_state();
    let again = static_part(&agent);
    let after = horon_agent_perf_counters::snapshot();
    assert!(
        after.enabled,
        "the counters are off, so the read count measures nothing"
    );
    assert_eq!(again, first);
    assert_eq!(
        after.prompt_source_reads - before.prompt_source_reads,
        0,
        "a turn that changed no persona read a prompt source"
    );
    persona_session::forget_session(agent.session_id());
}

#[tokio::test]
async fn worker_session_gets_the_name_without_the_persona_section() {
    let _guard = crate::storage::lock_test_env();
    let _home = PersonaHome::new();
    let parent = Session::create(None, None);
    persona_session::set_session_persona(&parent.id, Some("mira".to_string()));
    let child = Session::create(Some(parent.id.clone()), None);
    persona_session::inherit_session_persona(&parent.id, &child.id, RenderMode::NameOnly);

    let provider: Arc<dyn Provider> = Arc::new(NativeAutoCompactionProvider);
    let worker = Agent::new_with_session(provider, Registry::empty(), child, None);
    let prompt = static_part(&worker);
    assert!(prompt.contains("You are Mira,"), "{prompt}");
    assert!(!prompt.contains("# Persona"), "{prompt}");
    persona_session::forget_session(&parent.id);
    persona_session::forget_session(worker.session_id());
}

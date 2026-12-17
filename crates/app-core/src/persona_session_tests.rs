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
fn fork_inherits_full_and_task_worker_name_only() {
    let _guard = crate::storage::lock_test_env();
    let _home = Home::new();
    let parent = session("parent");
    let (fork, worker, plain_worker) = (session("fork"), session("worker"), session("plain-worker"));
    set_session_persona(&parent, Some("mira".to_string()));
    inherit_session_persona(&parent, &fork, RenderMode::Full);
    inherit_session_persona(&parent, &worker, RenderMode::NameOnly);
    inherit_session_persona(&session("no-selection"), &plain_worker, RenderMode::NameOnly);

    let (forked, fork_mode) = resolve_for_session(&fork, None);
    assert_eq!((forked.name.as_str(), fork_mode), ("Mira", RenderMode::Full));
    let (worked, worker_mode) = resolve_for_session(&worker, None);
    assert_eq!((worked.name.as_str(), worker_mode), ("Mira", RenderMode::NameOnly));
    let (plain, plain_mode) = resolve_for_session(&plain_worker, None);
    assert_eq!((plain.selector.as_str(), plain_mode), ("horon", RenderMode::NameOnly));

    for id in [&parent, &fork, &worker, &plain_worker] {
        forget_session(id);
    }
}

#[test]
fn command_rejects_unknown_and_reserved() {
    let _guard = crate::storage::lock_test_env();
    let _home = Home::new();
    let id = session("reject");
    for words in [
        &["use", "ghost"][..],
        &["delete", "horon"],
        &["set", "horon", "name", "X"],
        &["session", "ghost"],
        &["session", "Bad/ID"],
        &["dance"],
    ] {
        let before = generation();
        assert!(command(&id, &args(words)).is_err(), "{words:?} must fail");
        assert_eq!(generation(), before, "a refused {words:?} moved the generation");
    }
    assert_eq!(
        command(&id, &[]).unwrap().0["source"],
        "default",
        "nothing was selected"
    );
    forget_session(&id);
}

#[test]
fn mutating_verbs_move_the_generation_and_reads_do_not() {
    let _guard = crate::storage::lock_test_env();
    let _home = Home::new();
    let id = session("generation");
    for words in [
        &["status"][..],
        &["list"],
        &["show"],
        &["show", "mira"],
        &["validate", "mira"],
    ] {
        let before = generation();
        command(&id, &args(words)).unwrap();
        assert_eq!(generation(), before, "{words:?} only reads");
    }
    for words in [
        &["new", "nova"][..],
        &["set", "nova", "voice.tone", "warm"],
        &["use", "nova"],
        &["reset"],
        &["session", "mira"],
        &["session", "reset"],
        &["delete", "nova"],
    ] {
        let before = generation();
        command(&id, &args(words)).unwrap();
        assert!(generation() > before, "{words:?} changes what a prompt carries");
    }
    forget_session(&id);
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

#[test]
fn session_selects_a_project_persona_of_its_working_directory() {
    let _guard = crate::storage::lock_test_env();
    let _home = Home::new();
    let project = tempfile::tempdir().unwrap();
    let personas = project.path().join(".horon/personas");
    std::fs::create_dir_all(&personas).unwrap();
    std::fs::write(personas.join("repo.toml"), "name = \"Repo\"\n").unwrap();
    // A stored session that follows the default: the command finds its
    // working directory in the session's own metadata.
    let mut stored = crate::session::Session::create(None, None);
    stored.working_dir = Some(project.path().to_string_lossy().into_owned());
    stored.add_message(
        crate::message::Role::User,
        vec![crate::message::ContentBlock::Text {
            text: "hello".to_string(),
            cache_control: None,
        }],
    );
    stored.save().expect("save the session");
    let id = stored.id.clone();

    let unsaved = session("unsaved");
    let error = command(&unsaved, &args(&["session", "project:repo"])).unwrap_err();
    assert!(error.to_string().contains("after its first message"), "{error}");
    command(&unsaved, &args(&["set", "mira", "identity.role", "project:lead"]))
        .expect("a value that starts with project: is not a selector");

    assert!(command(&id, &args(&["use", "project:repo"])).is_err());
    command(&id, &args(&["session", "project:repo"])).unwrap();
    assert_eq!(resolve_for_session(&id, Some(project.path())).0.name, "Repo");
    forget_session(&id);
}

#[test]
fn set_joins_the_remaining_words_and_no_value_clears_the_key() {
    let _guard = crate::storage::lock_test_env();
    let home = Home::new();
    let id = session("set");
    command(&id, &args(&["set", "mira", "identity.role", "A", "pair", "programmer"])).unwrap();
    let file = home.dir.path().join("personas/mira.toml");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("role = \"A pair programmer\"")
    );

    command(&id, &args(&["set", "mira", "identity.role"])).unwrap();
    assert!(!std::fs::read_to_string(&file).unwrap().contains("role ="));
    forget_session(&id);
}

#[test]
fn applied_language_follows_the_applied_persona_and_forget_drops_the_session() {
    let _guard = crate::storage::lock_test_env();
    let _home = Home::new();
    let id = session("language");
    set_session_persona(&id, Some("mira".to_string()));
    let mira = crate::persona::resolve(Some("mira"), None);
    record_applied(&id, None, &mira);
    assert_eq!(applied_language(&id), Some(Language::Ko));

    forget_session(&id);
    assert_eq!(applied_language(&id), None);
    assert_eq!(
        resolve_for_session(&id, None).0.selector,
        "horon",
        "the selection went with it"
    );
}

#[test]
fn a_session_on_the_default_takes_its_language_only_while_it_is_configured() {
    let _guard = crate::storage::lock_test_env();
    let home = Home::new();
    home.set_active("mira");
    let id = session("default-language");
    record_applied(&id, None, &crate::persona::resolve(None, None));
    assert_eq!(applied_language(&id), Some(Language::Ko));
    assert_eq!(command(&id, &[]).unwrap().0["source"], "config");

    // Choosing a persona keeps the session's language until the next turn
    // re-applies, instead of falling back to the device for the rest of it.
    command(&id, &args(&["session", "horon"])).unwrap();
    assert_eq!(applied_language(&id), Some(Language::Ko));
    forget_session(&id);

    home.set_active("horon");
    assert_eq!(
        applied_language(&id),
        None,
        "a default no longer configured does not answer"
    );
}

#[test]
fn reset_clears_session_entry_on_next_apply_and_refreshes_default_language() {
    let _guard = crate::storage::lock_test_env();
    let home = Home::new();
    let id = session("reset-cleanup");
    let peer = session("reset-peer");

    // Resetting an already-default session does not insert an entry or move the generation.
    let before = generation();
    command(&id, &args(&["session", "reset"])).unwrap();
    assert_eq!(generation(), before);

    // Select a session persona, then reset it back to the default.
    command(&id, &args(&["session", "mira"])).unwrap();
    record_applied(&id, None, &crate::persona::resolve(Some("mira"), None));
    assert_eq!(applied_language(&id), Some(Language::Ko));

    command(&id, &args(&["session", "reset"])).unwrap();
    // While the turn is still running, the applied language stays intact.
    assert_eq!(applied_language(&id), Some(Language::Ko));

    // At the next turn start, applying the default drops the session entry and
    // refreshes the shared default language for all default-following sessions.
    home.set_active("mira");
    let resolved = resolve_for_session(&id, None).0;
    record_applied(&id, None, &resolved);
    assert_eq!(applied_language(&id), Some(Language::Ko));
    assert_eq!(applied_language(&peer), Some(Language::Ko));

    home.set_active("horon");
    let resolved = resolve_for_session(&id, None).0;
    record_applied(&id, None, &resolved);
    assert_eq!(applied_language(&id), None);
    assert_eq!(applied_language(&peer), None);
}

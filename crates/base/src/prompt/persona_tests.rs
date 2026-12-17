//! The persona in the static system prompt: where it goes, what a worker or a
//! replaced base prompt gets, and that switching needs no file read.

use super::*;
use crate::config::Config;
use crate::persona::{RenderMode, ResolvedPersona, resolve};
use crate::storage::{HomeEnvGuard, lock_test_env};

const MIRA: &str = "name = \"Mira\"\n[voice]\ntone = [\"warm\"]\n";

/// A temporary `HORON_HOME` holding `personas/mira.toml`, with no persona
/// environment override and the config cache dropped on entry and exit.
struct Home {
    dir: tempfile::TempDir,
    _guard: HomeEnvGuard,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp home");
        let guard = HomeEnvGuard::set(dir.path());
        crate::env::remove_var("HORON_AGENT_PERSONA");
        let personas = dir.path().join("personas");
        std::fs::create_dir_all(&personas).unwrap();
        std::fs::write(personas.join("mira.toml"), MIRA).unwrap();
        Config::invalidate_cache();
        Self { dir, _guard: guard }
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
        Config::invalidate_cache();
    }
}

fn static_part(working_dir: &Path, sources: &StaticPromptSources) -> String {
    let no_agents_md = (None, ContextInfo::default());
    build_system_prompt_split_with_snapshot(None, None, None, Some(working_dir), &no_agents_md, sources)
        .0
        .static_part
}

fn write_project_file(project: &Path, name: &str, text: &str) {
    let dir = project.join(".horon");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), text).unwrap();
}

#[test]
fn custom_persona_renders_after_base_and_before_agents_md() {
    let _lock = lock_test_env();
    let home = Home::new();
    home.set_active("mira");
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("AGENTS.md"), "project rules marker").unwrap();

    let agents_md = load_agents_md_files_from_dirs(project.path(), None);
    let sources = StaticPromptSources::load(Some(project.path()));
    let (split, _) =
        build_system_prompt_split_with_snapshot(None, None, None, Some(project.path()), &agents_md, &sources);
    let (full, _) = build_system_prompt_full(None, &[], None, Some(project.path()));

    for prompt in [&split.static_part, &full] {
        assert!(prompt.contains("You are Mira,"), "{prompt}");
        assert!(prompt.contains("Identify as Mira;"), "{prompt}");
        assert!(!prompt.contains("You are Horon,"), "{prompt}");
        let persona = prompt.find("\n\n# Persona\n\n").expect("persona section");
        let agents = prompt
            .find("# Project Instructions (AGENTS.md)")
            .expect("project instructions");
        assert!(persona < agents, "the persona follows the base prompt: {prompt}");
        assert!(
            prompt.contains("- Tone: aim for \"warm\"\n\n# Project Instructions (AGENTS.md)"),
            "nothing sits between the persona and the project instructions: {prompt}"
        );
    }
    assert!(!split.dynamic_part.contains("# Persona"));
}

#[test]
fn default_persona_keeps_static_prompt_identical() {
    let _lock = lock_test_env();
    let home = Home::new();
    // A file under the built-in id would break the prompt if it were read.
    std::fs::write(home.dir.path().join("personas/horon.toml"), "not toml").unwrap();
    let project = tempfile::tempdir().unwrap();

    let unset = build_system_prompt_split(None, &[], None, Some(project.path()))
        .0
        .static_part;
    let (unset_full, _) = build_system_prompt_full(None, &[], None, Some(project.path()));
    home.set_active("horon");
    let horon = build_system_prompt_split(None, &[], None, Some(project.path()))
        .0
        .static_part;
    let (horon_full, _) = build_system_prompt_full(None, &[], None, Some(project.path()));

    assert_eq!(unset, horon);
    assert_eq!(unset_full, horon_full);
    for prompt in [&unset, &unset_full] {
        assert!(prompt.starts_with(DEFAULT_SYSTEM_PROMPT.trim_end()), "{prompt}");
        assert!(!prompt.contains("# Persona"), "{prompt}");
    }
}

#[test]
fn worker_and_replaced_base_get_no_substitution_or_no_section() {
    let _lock = lock_test_env();
    let _home = Home::new();
    let mira = resolve(Some("mira"), None);
    assert_eq!(mira.name, "Mira");

    let worker_dir = tempfile::tempdir().unwrap();
    let worker = StaticPromptSources::load_with_persona(Some(worker_dir.path()), true, &mira, RenderMode::NameOnly);
    let worker_prompt = static_part(worker_dir.path(), &worker);
    assert!(worker_prompt.contains("You are Mira,"), "{worker_prompt}");
    assert!(worker_prompt.contains("Identify as Mira;"), "{worker_prompt}");
    assert!(!worker_prompt.contains("# Persona"), "{worker_prompt}");

    let replaced_dir = tempfile::tempdir().unwrap();
    write_project_file(replaced_dir.path(), "system-prompt.md", "You are a custom agent.\n");
    let replaced = StaticPromptSources::load_with_persona(Some(replaced_dir.path()), false, &mira, RenderMode::Full);
    let replaced_prompt = static_part(replaced_dir.path(), &replaced);
    assert!(
        replaced_prompt.starts_with("You are a custom agent.\n\n# Persona\n\n"),
        "a replaced base prompt stays as written and the persona follows it: {replaced_prompt}"
    );
    assert!(!replaced_prompt.contains("You are Mira,"), "{replaced_prompt}");
}

#[test]
fn apply_persona_rereads_no_base_or_overlay_file() {
    let _lock = lock_test_env();
    let _home = Home::new();
    let mira = resolve(Some("mira"), None);

    // A replaced base and an overlay are captured once; editing them on disk
    // afterwards does not reach a persona switch.
    let project = tempfile::tempdir().unwrap();
    write_project_file(project.path(), "system-prompt.md", "Captured base.\n");
    write_project_file(project.path(), "prompt-overlay.md", "captured overlay marker\n");
    let mut sources = StaticPromptSources::load_with_persona(
        Some(project.path()),
        false,
        &ResolvedPersona::builtin(),
        RenderMode::Full,
    );
    write_project_file(project.path(), "system-prompt.md", "Changed base.\n");
    write_project_file(project.path(), "prompt-overlay.md", "changed overlay marker\n");
    sources.apply_persona(&mira, RenderMode::Full);
    let switched = static_part(project.path(), &sources);
    assert!(switched.starts_with("Captured base.\n\n# Persona\n\n"), "{switched}");
    assert!(switched.contains("captured overlay marker"), "{switched}");
    assert!(!switched.contains("Changed base.") && !switched.contains("changed overlay marker"));

    // Switching to a persona and back restores the built-in prefix byte for byte.
    let default_dir = tempfile::tempdir().unwrap();
    let mut sources = StaticPromptSources::load_with_persona(
        Some(default_dir.path()),
        false,
        &ResolvedPersona::builtin(),
        RenderMode::Full,
    );
    let before = static_part(default_dir.path(), &sources);
    sources.apply_persona(&mira, RenderMode::Full);
    assert!(static_part(default_dir.path(), &sources).contains("You are Mira,"));
    sources.apply_persona(&ResolvedPersona::builtin(), RenderMode::Full);
    assert_eq!(static_part(default_dir.path(), &sources), before);
}

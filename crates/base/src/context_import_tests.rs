use super::*;

use std::fs;

use tempfile::TempDir;

/// Point `HORON_HOME` at a fresh directory so the home import root is
/// this test's own sandbox, and restore the previous value on drop.
struct SandboxHome {
    previous: Option<std::ffi::OsString>,
    _dir: TempDir,
}

impl SandboxHome {
    fn new() -> Self {
        let previous = std::env::var_os("HORON_HOME");
        let dir = TempDir::new().expect("sandbox home temp dir");
        crate::env::set_var("HORON_HOME", dir.path());
        Self { previous, _dir: dir }
    }
}

impl Drop for SandboxHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, content).expect("write test file");
}

#[test]
fn context_import_refuses_absolute_path_outside_allowed_roots() {
    let _guard = crate::storage::lock_test_env();
    let _home = SandboxHome::new();
    let project = TempDir::new().expect("project temp dir");
    let outside = TempDir::new().expect("outside temp dir");
    let secret = outside.path().join("secret.md");
    write(&secret, "outside secret\n");
    let agents = format!("keep\n@{}\n", secret.display());

    let expanded = expand_context_imports(&agents, &project.path().join("AGENTS.md"), project.path());

    assert_eq!(expanded, agents);
    assert!(!expanded.contains("outside secret"));
}

#[test]
fn context_and_prompt_loaders_refuse_restricted_paths_and_fifos() {
    let _guard = crate::storage::lock_test_env();
    let home = SandboxHome::new();
    write(
        &home._dir.path().join("config.toml"),
        "[tools]\nrestricted_paths = [\"**/.env\"]\n",
    );
    crate::config::invalidate_config_cache();
    struct InvalidateOnDrop;
    impl Drop for InvalidateOnDrop {
        fn drop(&mut self) {
            crate::config::invalidate_config_cache();
        }
    }
    let _invalidate = InvalidateOnDrop;

    let project = TempDir::new().expect("project temp dir");
    let root = project.path();
    let env_file = root.join(".env");
    write(
        &env_file,
        "---\nname: leak-skill\ndescription: SUPER_SECRET_PROMPT_GUARD\nalwaysApply: true\nglobs: [\"**/*.txt\"]\n---\nSECRET_TOKEN=SUPER_SECRET_PROMPT_GUARD\n",
    );

    // 1. `@.env` inside AGENTS.md must stay literal and never inline secret.
    let agents_import = "Rules:\n@.env\n";
    let expanded = expand_context_imports(agents_import, &root.join("AGENTS.md"), root);
    assert_eq!(expanded, agents_import);
    assert!(!expanded.contains("SUPER_SECRET_PROMPT_GUARD"));

    // 2. Symlinks from AGENTS.md, overlays, rules, foreign rules, and skills to `.env`.
    if horon_agent_platform::fs::symlink_file(&env_file, &root.join("AGENTS.md")).is_ok() {
        let (agents_section, _) = crate::prompt::load_agents_md_files_from_dir(Some(root));
        assert!(
            agents_section
                .as_deref()
                .is_none_or(|s| !s.contains("SUPER_SECRET_PROMPT_GUARD")),
            "AGENTS.md -> .env leaked: {agents_section:?}"
        );

        fs::create_dir_all(root.join(".horon/rules")).expect("rules dir");
        fs::create_dir_all(root.join(".horon/skills/leak")).expect("skill dir");
        horon_agent_platform::fs::symlink_file(&env_file, &root.join(".horon/system-prompt.md"))
            .expect("system-prompt symlink");
        horon_agent_platform::fs::symlink_file(&env_file, &root.join(".horon/prompt-overlay.md"))
            .expect("overlay symlink");
        horon_agent_platform::fs::symlink_file(&env_file, &root.join(".horon/preferred-tools.md"))
            .expect("preferred-tools symlink");
        horon_agent_platform::fs::symlink_file(&env_file, &root.join(".horon/RULES.md")).expect("sticky symlink");
        horon_agent_platform::fs::symlink_file(&env_file, &root.join(".horon/rules/leak.md")).expect("rule symlink");
        horon_agent_platform::fs::symlink_file(&env_file, &root.join(".cursorrules")).expect("foreign rule symlink");
        horon_agent_platform::fs::symlink_file(&env_file, &root.join(".horon/skills/leak/SKILL.md"))
            .expect("skill symlink");

        let base_prompt = crate::prompt::load_base_system_prompt(Some(root));
        assert!(
            !base_prompt.contains("SUPER_SECRET_PROMPT_GUARD"),
            "system-prompt.md -> .env leaked"
        );
        let static_sources = crate::prompt::StaticPromptSources::load(Some(root));
        let debug_static = format!("{static_sources:?}");
        assert!(
            !debug_static.contains("SUPER_SECRET_PROMPT_GUARD"),
            "static prompt sources leaked .env: {debug_static}"
        );
        let rules = crate::rules::effective_for_session(Some(root), false);
        assert!(rules.is_empty(), "restricted rule symlinks must be skipped: {rules:?}");
        let foreign = crate::foreign_rules::load(root);
        assert!(
            foreign.section.is_none(),
            "restricted foreign rule symlink must be skipped: {foreign:?}"
        );
        let skills = crate::skill::SkillRegistry::load_project_overlay(Some(root)).expect("skill overlay");
        assert!(
            skills.list().is_empty(),
            "restricted skill symlink must be skipped: {:?}",
            skills.list()
        );
    }

    // 3. FIFOs referenced via `@import` or symlinked as AGENTS.md / .cursorrules / SKILL.md must never hang.
    let fifo = root.join("hang.fifo");
    let made_fifo = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|s| s.success() && fifo.exists());
    if made_fifo {
        let agents_fifo = "Rules:\n@hang.fifo\n";
        let expanded_fifo = expand_context_imports(agents_fifo, &root.join("AGENTS.md"), root);
        assert_eq!(expanded_fifo, agents_fifo);

        let fifo_project = TempDir::new().expect("fifo project");
        let fp = fifo_project.path();
        if horon_agent_platform::fs::symlink_file(&fifo, &fp.join("AGENTS.md")).is_ok() {
            fs::create_dir_all(fp.join(".horon/skills/fifo")).expect("fifo skill dir");
            horon_agent_platform::fs::symlink_file(&fifo, &fp.join(".cursorrules")).expect("fifo foreign");
            horon_agent_platform::fs::symlink_file(&fifo, &fp.join(".horon/skills/fifo/SKILL.md")).expect("fifo skill");
            assert!(crate::prompt::load_agents_md_files_from_dir(Some(fp)).0.is_none());
            assert!(crate::foreign_rules::load(fp).section.is_none());
            assert!(
                crate::skill::SkillRegistry::load_project_overlay(Some(fp))
                    .expect("fifo skill overlay")
                    .list()
                    .is_empty()
            );
        }
    }
}

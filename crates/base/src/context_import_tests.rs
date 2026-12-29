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

#[test]
fn non_utf8_imports_and_native_rules_decode_utf16_and_surface_unreadable_notices() {
    let _guard = crate::storage::lock_test_env();
    let _home = SandboxHome::new();
    let project = TempDir::new().expect("project temp dir");
    let root = project.path();

    let utf16_le = |text: &str| -> Vec<u8> {
        std::iter::once(0xfeffu16)
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect()
    };
    let utf16_be = |text: &str| -> Vec<u8> {
        std::iter::once(0xfeffu16)
            .chain(text.encode_utf16())
            .flat_map(u16::to_be_bytes)
            .collect()
    };

    // 1. `@import` decodes UTF-16LE (and expands nested imports inside it) and surfaces
    //    the UTF-8 notice for CP949 files without feeding notices back into expansion.
    fs::write(root.join("nested.md"), "nested utf8 rule\n").expect("write nested");
    fs::write(root.join("utf16_inc.md"), utf16_le("규칙 UTF16\n@nested.md\n")).expect("write utf16_inc");
    fs::write(root.join("cp949_inc.md"), [0xb1, 0xd4, 0xc4, 0xa2]).expect("write cp949_inc");
    let expanded = expand_context_imports("@utf16_inc.md\n@cp949_inc.md\n", &root.join("AGENTS.md"), root);
    assert!(expanded.contains("규칙 UTF16"), "{expanded}");
    assert!(expanded.contains("nested utf8 rule"), "{expanded}");
    assert!(expanded.contains("cp949_inc.md"), "{expanded}");
    assert!(expanded.contains("save it as UTF-8"), "{expanded}");

    // 2. Native rules under `.horon/rules/` parse UTF-16LE/BE frontmatter (including
    //    `enabled: false` and conditional metadata), surface unreadable non-UTF-8 files as
    //    always-apply notices, and leave valid plain UTF-8 rules without frontmatter unchanged.
    let rules_dir = root.join(".horon/rules");
    fs::create_dir_all(&rules_dir).expect("create rules dir");
    fs::write(
        rules_dir.join("utf16_always.md"),
        utf16_le("---\nalwaysApply: true\n---\nUTF16 sticky body\n"),
    )
    .expect("write utf16_always");
    fs::write(
        rules_dir.join("utf16_off.md"),
        utf16_le("---\nenabled: false\nalwaysApply: true\n---\nshould stay disabled\n"),
    )
    .expect("write utf16_off");
    fs::write(
        rules_dir.join("utf16_cond.md"),
        utf16_be("---\ndescription: Rust guide\nglobs: [\"*.rs\"]\n---\ncond body\n"),
    )
    .expect("write utf16_cond");
    fs::write(rules_dir.join("cp949_plain.md"), [0xb1, 0xd4, 0xc4, 0xa2]).expect("write cp949_plain");
    let mut cp949_fm = b"---\ndescription: ".to_vec();
    cp949_fm.extend_from_slice(&[0xb1, 0xd4, 0xc4, 0xa2]);
    cp949_fm.extend_from_slice(b"\n---\nbody\n");
    fs::write(rules_dir.join("cp949_fm.md"), cp949_fm).expect("write cp949_fm");
    fs::write(
        rules_dir.join("utf32_le.md"),
        [0xff, 0xfe, 0x00, 0x00, b'A', 0x00, 0x00, 0x00],
    )
    .expect("write utf32_le");
    fs::write(
        rules_dir.join("claude_paths.md"),
        "---\npaths:\n  - \"src/**/*.ts\"\n  - \"*.tsx\"\n---\nbody\n",
    )
    .expect("write claude_paths");
    fs::write(rules_dir.join("plain_utf8.md"), "plain utf8 rule without frontmatter\n").expect("write plain_utf8");

    let registry = crate::rules::RuleRegistry::load(Some(root), false);

    let always = registry.get("utf16_always").expect("utf16_always rule");
    assert!(always.always_apply);
    assert_eq!(always.body().expect("utf16_always body").as_ref(), "UTF16 sticky body");

    assert!(registry.get("utf16_off").is_none(), "enabled: false must omit rule");

    let cond = registry.get("utf16_cond").expect("utf16_cond rule");
    assert!(!cond.always_apply);
    assert_eq!(cond.description.as_deref(), Some("Rust guide"));
    assert_eq!(cond.globs, vec!["*.rs"]);
    assert_eq!(cond.body().expect("utf16_cond body").as_ref(), "cond body");

    for unreadable in ["cp949_plain", "cp949_fm", "utf32_le"] {
        let rule = registry
            .get(unreadable)
            .unwrap_or_else(|| panic!("{unreadable} missing"));
        assert!(rule.always_apply, "{unreadable} must surface as always_apply notice");
        let body = rule.body().expect("unreadable rule body");
        assert!(
            body.contains("save it as UTF-8") && body.contains(unreadable),
            "unexpected body for {unreadable}: {body}"
        );
    }

    let copied = registry.get("claude_paths").expect("claude_paths rule");
    assert_eq!(copied.globs, vec!["src/**/*.ts", "*.tsx"]);

    let plain = registry.get("plain_utf8").expect("plain_utf8 rule");
    assert!(!plain.always_apply);
    assert!(plain.description.is_none());
    assert!(plain.globs.is_empty());
}

//! Tests for the skill source table and its parallel read.

use super::SkillRegistry;
use std::path::{Path, PathBuf};

/// A sandboxed `HORON_HOME` for one test.
///
/// `user_home_path` resolves other tools' directories under
/// `<home>/external`, so a test never reads or writes the real `~/.claude`,
/// `~/.agents`, or `~/.codex`.
struct Sandbox {
    home: tempfile::TempDir,
    previous_home: Option<std::ffi::OsString>,
}

impl Sandbox {
    /// `config` is written as `<home>/config.toml` when it is not empty.
    fn with_config(config: &str) -> Self {
        // The environment and the cached config are process-global.
        let previous_home = std::env::var_os("HORON_HOME");
        let home = tempfile::tempdir().expect("sandbox home");
        crate::env::set_var("HORON_HOME", home.path());
        if !config.is_empty() {
            std::fs::write(home.path().join("config.toml"), config).expect("write sandbox config");
        }
        crate::config::Config::invalidate_cache();
        Self { home, previous_home }
    }

    /// A path under horon-agent's own home.
    fn agent(&self, relative: &str) -> PathBuf {
        self.home.path().join(relative)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        match self.previous_home.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

/// Every loaded skill as `name path`, sorted by name.
fn listing(registry: &SkillRegistry) -> Vec<String> {
    registry
        .list()
        .iter()
        .map(|skill| format!("{} {}", skill.name, skill.path.display()))
        .collect()
}

/// Write `SKILL.md` for `name` with a body of its own, so two sources can hold
/// different skills under one name.
fn write_skill_with_body(skills_dir: &Path, name: &str, body: &str) {
    let dir = skills_dir.join(name);
    std::fs::create_dir_all(&dir).expect("create skill dir");
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: Skill {name}\n---\n\n{body}\n"),
    )
    .expect("write skill");
}

#[test]
fn structural_catalog_frontmatter_only() {
    let _env_guard = crate::storage::lock_test_env();
    let sandbox = Sandbox::with_config("");
    let skills_dir = sandbox.agent("skills");
    let body = "b".repeat(32 * 1024);
    for index in 0..200 {
        write_skill_with_body(&skills_dir, &format!("catalog-{index:03}"), &body);
    }

    // The counters are process-wide; the gate runs this test alone with
    // `--test-threads=1`, and the lock keeps sibling counter tests out.
    let _counter_guard = super::test_support::counter_lock();
    let before = horon_agent_perf_counters::snapshot();
    let registry = SkillRegistry::load_global().expect("load skills");
    let skills = registry.list().len();
    let after = horon_agent_perf_counters::snapshot();
    assert_eq!(skills, 200, "every catalog skill is listed: {:?}", listing(&registry));
    assert!(after.enabled, "the structural measurement needs the perf counters on");

    println!(
        "STRUCTURAL_PERF section=skill source=skill-catalog skills={skills} skill_catalog_file_reads={} \
         skill_catalog_bytes={}",
        after.skill_file_reads - before.skill_file_reads,
        after.skill_bytes_read - before.skill_bytes_read,
    );
}

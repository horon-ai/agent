//! Behavioral tests for native rule discovery, caching, roles, and filters.

use super::{
    RULES_ALLOW_ENV, RuleRegistry, effective_for_session, parse_patterns, present_sources, register_session_role,
    session_is_subagent,
};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Sandbox {
    home: tempfile::TempDir,
    prev_home: Option<OsString>,
    prev_no_rules: Option<OsString>,
    prev_allow: Option<OsString>,
}

impl Sandbox {
    fn with_config(config_toml: &str) -> Self {
        let prev_home = std::env::var_os("HORON_HOME");
        let prev_no_rules = std::env::var_os(crate::prompt::NO_RULES_ENV);
        let prev_allow = std::env::var_os(RULES_ALLOW_ENV);

        let home = tempfile::tempdir().expect("sandbox home");
        crate::env::set_var("HORON_HOME", home.path());
        crate::env::remove_var(crate::prompt::NO_RULES_ENV);
        crate::env::remove_var(RULES_ALLOW_ENV);

        if !config_toml.is_empty() {
            std::fs::write(home.path().join("config.toml"), config_toml).expect("write sandbox config");
        }
        crate::config::Config::invalidate_cache();

        Self {
            home,
            prev_home,
            prev_no_rules,
            prev_allow,
        }
    }

    fn agent(&self, relative: &str) -> PathBuf {
        self.home.path().join(relative)
    }

    fn user(&self, relative: &str) -> PathBuf {
        self.home.path().join("external").join(relative)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        restore_env("HORON_HOME", self.prev_home.take());
        restore_env(crate::prompt::NO_RULES_ENV, self.prev_no_rules.take());
        restore_env(RULES_ALLOW_ENV, self.prev_allow.take());
        crate::config::Config::invalidate_cache();
    }
}

fn restore_env(key: &str, previous: Option<OsString>) {
    match previous {
        Some(value) => crate::env::set_var(key, value),
        None => crate::env::remove_var(key),
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(path, content).expect("write rule file");
}

#[test]
fn priority_order_merges_project_and_user_sources_with_first_wins() {
    let _env_guard = crate::storage::lock_test_env();
    let sandbox = Sandbox::with_config("[rules]\nomp_user = true\n");
    let workspace = tempfile::tempdir().expect("workspace");
    let ws = workspace.path();

    // Colliding rule `shared`: project horon-agent wins over project agents/omp and all user sources.
    write_file(&ws.join(".horon/rules/shared.md"), "project-horon-shared");
    write_file(&ws.join(".agents/rules/shared.md"), "project-agents-shared");
    write_file(&ws.join(".omp/rules/shared.md"), "project-omp-shared");
    write_file(&sandbox.agent("rules/shared.md"), "user-horon-shared");
    write_file(&sandbox.user(".agents/rules/shared.md"), "user-agents-shared");
    write_file(&sandbox.user(".omp/agent/rules/shared.md"), "user-omp-shared");

    // Colliding within project `agents` vs `omp`: `.agents/rules` outranks `.agent/rules` outranks `.omp/rules`.
    write_file(&ws.join(".agents/rules/tier-proj.md"), "from-project-agents");
    write_file(&ws.join(".agent/rules/tier-proj.md"), "from-project-agent-singular");
    write_file(&ws.join(".omp/rules/tier-proj.md"), "from-project-omp");
    write_file(&ws.join(".agent/rules/singular-proj.mdc"), "from-project-singular-only");
    write_file(&ws.join(".omp/rules/omp-proj.md"), "from-project-omp-only");

    // Sticky `RULES.md`: `.horon/RULES.md` wins `RULES@project` over `.omp/RULES.md`,
    // and `~/.horon/RULES.md` wins `RULES` over `~/.omp/agent/RULES.md`; both coexist.
    write_file(&ws.join(".horon/RULES.md"), "project-sticky-horon");
    write_file(&ws.join(".omp/RULES.md"), "project-sticky-omp");
    write_file(&sandbox.agent("RULES.md"), "user-sticky-horon");
    write_file(&sandbox.user(".omp/agent/RULES.md"), "user-sticky-omp");

    // User-level ordering: `~/.horon/rules` > `~/.agents/rules` > `~/.agent/rules` > `~/.omp/agent/rules`.
    write_file(&sandbox.agent("rules/tier-user.md"), "from-user-horon");
    write_file(&sandbox.user(".agents/rules/tier-user.md"), "from-user-agents");
    write_file(
        &sandbox.user(".agents/rules/user-agents-only.md"),
        "from-user-agents-only",
    );
    write_file(
        &sandbox.user(".agent/rules/user-singular-only.md"),
        "from-user-singular-only",
    );
    write_file(
        &sandbox.user(".omp/agent/rules/user-omp-only.mdc"),
        "from-user-omp-only",
    );

    let rules = effective_for_session(Some(ws), false);
    let summary: Vec<(&str, &str, bool, String)> = rules
        .iter()
        .map(|rule| {
            (
                rule.name.as_str(),
                rule.source_id,
                rule.always_apply,
                rule.body().expect("read body").to_string(),
            )
        })
        .collect();

    assert_eq!(
        summary,
        vec![
            ("shared", "horon-agent", false, "project-horon-shared".to_string()),
            ("RULES@project", "horon-agent", true, "project-sticky-horon".to_string()),
            ("tier-proj", "agents", false, "from-project-agents".to_string()),
            (
                "singular-proj",
                "agents",
                false,
                "from-project-singular-only".to_string()
            ),
            ("omp-proj", "omp", false, "from-project-omp-only".to_string()),
            ("tier-user", "horon-agent", false, "from-user-horon".to_string()),
            ("RULES", "horon-agent", true, "user-sticky-horon".to_string()),
            ("user-agents-only", "agents", false, "from-user-agents-only".to_string()),
            (
                "user-singular-only",
                "agents",
                false,
                "from-user-singular-only".to_string()
            ),
            ("user-omp-only", "omp", false, "from-user-omp-only".to_string()),
        ]
    );
}

#[test]
fn omp_user_sources_stay_ignored_by_default_and_sandbox_isolates_host_home() {
    let _env_guard = crate::storage::lock_test_env();
    let sandbox = Sandbox::with_config("");
    let workspace = tempfile::tempdir().expect("workspace");
    let ws = workspace.path();

    // Without `[rules] omp_user = true`, `~/.omp/agent` files are ignored and real host home never leaks.
    write_file(&sandbox.user(".omp/agent/rules/omp-secret.md"), "omp-body");
    write_file(&sandbox.user(".omp/agent/RULES.md"), "omp-sticky");
    assert!(effective_for_session(Some(ws), false).is_empty());
    assert!(present_sources(Some(ws)).is_empty());

    write_file(&sandbox.agent("rules/horon-own.md"), "horon-body");
    let off_names: Vec<String> = effective_for_session(Some(ws), false)
        .into_iter()
        .map(|rule| rule.name)
        .collect();
    assert_eq!(off_names, vec!["horon-own".to_string()]);
    assert_eq!(present_sources(Some(ws)), vec!["~/.horon/rules"]);

    // Opting in via `config.toml` surfaces `~/.omp/agent/rules` and `~/.omp/agent/RULES.md`.
    write_file(&sandbox.agent("config.toml"), "[rules]\nomp_user = true\n");
    crate::config::Config::invalidate_cache();

    let on_names: Vec<String> = effective_for_session(Some(ws), false)
        .into_iter()
        .map(|rule| rule.name)
        .collect();
    assert_eq!(
        on_names,
        vec!["horon-own".to_string(), "omp-secret".to_string(), "RULES".to_string(),]
    );
    assert_eq!(
        present_sources(Some(ws)),
        vec!["~/.horon/rules", "~/.omp/agent/rules", "~/.omp/agent/RULES.md"]
    );
}

#[test]
fn body_cache_and_overlay_reuse_arc_when_unchanged_and_reload_on_edit() {
    let _env_guard = crate::storage::lock_test_env();
    let _sandbox = Sandbox::with_config("");
    let workspace = tempfile::tempdir().expect("workspace");
    let ws = workspace.path();

    let rule_path = ws.join(".horon/rules/cacheable.md");
    write_file(&rule_path, "---\ndescription: Cached rule\n---\ninitial body\n");

    let first_set = effective_for_session(Some(ws), false);
    assert_eq!(first_set.len(), 1);
    let body_one = first_set[0].body().expect("initial body load");
    assert_eq!(&*body_one, "initial body");

    // Unchanged stamp across repeated `effective_for_session` reuses the exact `Arc<str>` allocation.
    let second_set = effective_for_session(Some(ws), false);
    let body_two = second_set[0].body().expect("cached body load");
    assert!(Arc::ptr_eq(&body_one, &body_two));

    // Adding a sibling rule rebuilds the directory print while reusing the untouched rule's body allocation.
    write_file(&ws.join(".horon/rules/sibling.md"), "sibling body");
    let third_set = effective_for_session(Some(ws), false);
    assert_eq!(third_set.len(), 2);
    let untouched = third_set
        .iter()
        .find(|rule| rule.name == "cacheable")
        .expect("cacheable rule still present")
        .body()
        .expect("reused body load");
    assert!(Arc::ptr_eq(&body_one, &untouched));

    // Rewriting the file on disk invalidates the stamp and loads the new text on both handles.
    write_file(
        &rule_path,
        "---\ndescription: Cached rule\n---\nupdated body after edit\n",
    );
    let body_from_old_handle = first_set[0].body().expect("reload from existing handle");
    assert!(!Arc::ptr_eq(&body_one, &body_from_old_handle));
    assert_eq!(&*body_from_old_handle, "updated body after edit");

    let fourth_set = effective_for_session(Some(ws), false);
    let body_four = fourth_set
        .iter()
        .find(|rule| rule.name == "cacheable")
        .expect("cacheable rule")
        .body()
        .expect("reload from fresh discovery");
    assert!(!Arc::ptr_eq(&body_one, &body_four));
    assert_eq!(&*body_four, "updated body after edit");

    // Re-pointing a symlinked rule file also invalidates the stamp and loads the new target.
    let target_a = workspace.path().join("target-a.md");
    let target_b = workspace.path().join("target-b.md");
    write_file(&target_a, "from target A");
    write_file(&target_b, "from target B with different length");
    let link_path = ws.join(".horon/rules/linked.md");
    match horon_agent_platform::fs::symlink_file(&target_a, &link_path) {
        Ok(()) => {
            let linked_v1 = RuleRegistry::load(Some(ws), false)
                .get("linked")
                .expect("linked rule")
                .body()
                .expect("linked v1");
            assert_eq!(&*linked_v1, "from target A");

            std::fs::remove_file(&link_path).expect("remove old link");
            horon_agent_platform::fs::symlink_file(&target_b, &link_path).expect("repoint link");
            let linked_v2 = RuleRegistry::load(Some(ws), false)
                .get("linked")
                .expect("repointed linked rule")
                .body()
                .expect("linked v2");
            assert!(!Arc::ptr_eq(&linked_v1, &linked_v2));
            assert_eq!(&*linked_v2, "from target B with different length");
        }
        // Unprivileged Windows runners lack SeCreateSymbolicLinkPrivilege (OS error 1314).
        Err(error) if error.raw_os_error() == Some(1314) => {}
        Err(error) => panic!("failed to create rule symlink: {error}"),
    }
}

#[test]
fn disabled_rules_are_excluded_and_project_disabled_suppresses_user_rule() {
    let _env_guard = crate::storage::lock_test_env();
    let sandbox = Sandbox::with_config("");
    let workspace = tempfile::tempdir().expect("workspace");
    let ws = workspace.path();

    // User has `override-me` enabled, project disables `override-me`: must suppress user's copy.
    write_file(
        &sandbox.agent("rules/override-me.md"),
        "user copy that should be suppressed",
    );
    write_file(
        &ws.join(".horon/rules/override-me.md"),
        "---\nenabled: false\n---\nproject disabled\n",
    );

    // Standalone disabled rule and disabled `.horon/RULES.md` suppressing `.omp/RULES.md`.
    write_file(
        &ws.join(".horon/rules/standalone-off.md"),
        "---\nenabled: false\n---\noff\n",
    );
    write_file(
        &ws.join(".horon/RULES.md"),
        "---\nenabled: false\n---\ndisabled sticky\n",
    );
    write_file(&ws.join(".omp/RULES.md"), "fallback sticky that stays suppressed");
    write_file(&ws.join(".horon/rules/active.md"), "kept body");

    let names: Vec<String> = effective_for_session(Some(ws), false)
        .into_iter()
        .map(|rule| rule.name)
        .collect();
    assert_eq!(names, vec!["active".to_string()]);
}

#[test]
fn session_roles_route_main_and_sub_agent_rules() {
    let _env_guard = crate::storage::lock_test_env();
    let _sandbox = Sandbox::with_config("");
    let workspace = tempfile::tempdir().expect("workspace");
    let ws = workspace.path();

    assert!(!session_is_subagent(""));
    assert!(!session_is_subagent("rules-unknown-session"));
    register_session_role("", true);
    assert!(!session_is_subagent(""));

    // Exceeding the 1024-entry cap evicts the least-recently-used entry without panicking.
    for index in 0..1030 {
        register_session_role(&format!("rules-evict-{index}"), true);
    }
    assert!(!session_is_subagent("rules-evict-0"));
    assert!(session_is_subagent("rules-evict-1029"));

    register_session_role("rules-session-main", true);
    register_session_role("rules-session-main", false);
    register_session_role("rules-session-sub", true);
    assert!(!session_is_subagent("rules-session-main"));
    assert!(session_is_subagent("rules-session-sub"));

    write_file(&ws.join(".horon/rules/01-both.md"), "applies to both");
    write_file(
        &ws.join(".horon/rules/02-main.md"),
        "---\nagents: [Main]\n---\nmain only\n",
    );
    write_file(
        &ws.join(".horon/rules/03-sub.md"),
        "---\nagents: [\"SUB*\"]\n---\nsub only\n",
    );
    write_file(
        &ws.join(".horon/RULES.md"),
        "---\nagents: sub\n---\nsticky for sub only\n",
    );

    let main_names: Vec<String> = RuleRegistry::load_for_session(Some(ws), "rules-session-main")
        .into_rules()
        .into_iter()
        .map(|rule| rule.name)
        .collect();
    assert_eq!(main_names, vec!["01-both".to_string(), "02-main".to_string()]);

    let sub_names: Vec<String> = RuleRegistry::load_for_session(Some(ws), "rules-session-sub")
        .into_rules()
        .into_iter()
        .map(|rule| rule.name)
        .collect();
    assert_eq!(
        sub_names,
        vec!["01-both".to_string(), "03-sub".to_string(), "RULES@project".to_string(),]
    );
}

#[test]
fn allow_patterns_and_no_rules_env_control_effective_set_and_present_sources() {
    let _env_guard = crate::storage::lock_test_env();
    let sandbox = Sandbox::with_config("");
    let workspace = tempfile::tempdir().expect("workspace");
    let ws = workspace.path();

    write_file(&ws.join(".horon/RULES.md"), "project sticky");
    write_file(&sandbox.agent("RULES.md"), "user sticky");
    write_file(&ws.join(".horon/rules/lang.rust.async.md"), "rust async");
    write_file(&ws.join(".horon/rules/lang.python.md"), "python");

    let parsed = parse_patterns(" RULES@project , lang.rust* ").expect("valid @ and . patterns");
    assert_eq!(parsed, vec!["RULES@project".to_string(), "lang.rust*".to_string()]);

    // When `HORON_AGENT_RULES_ALLOW` is unset, every rule stays active even if an unrelated env var is present.
    crate::env::set_var("HORON_AGENT_UNRELATED_FILTER", "lang.python");
    let unfiltered_names: Vec<String> = effective_for_session(Some(ws), false)
        .into_iter()
        .map(|rule| rule.name)
        .collect();
    crate::env::remove_var("HORON_AGENT_UNRELATED_FILTER");
    assert_eq!(
        unfiltered_names,
        vec![
            "lang.python".to_string(),
            "lang.rust.async".to_string(),
            "RULES@project".to_string(),
            "RULES".to_string(),
        ]
    );

    // `HORON_AGENT_RULES_ALLOW` filters the effective set to matching patterns, and an empty value allows none.
    crate::env::set_var(RULES_ALLOW_ENV, "");
    assert!(effective_for_session(Some(ws), false).is_empty());

    crate::env::set_var(RULES_ALLOW_ENV, parsed.join(","));
    let allowed_names: Vec<String> = effective_for_session(Some(ws), false)
        .into_iter()
        .map(|rule| rule.name)
        .collect();
    assert_eq!(
        allowed_names,
        vec!["lang.rust.async".to_string(), "RULES@project".to_string()]
    );

    // `HORON_AGENT_NO_RULES=1` wins over allow patterns, while `present_sources` still reports disk sources.
    crate::env::set_var(crate::prompt::NO_RULES_ENV, "1");
    assert!(effective_for_session(Some(ws), false).is_empty());
    assert_eq!(
        present_sources(Some(ws)),
        vec![".horon/rules", ".horon/RULES.md", "~/.horon/RULES.md"]
    );
}

#[test]
fn parse_patterns_rejects_empty_overlong_excess_and_unsafe_characters() {
    let empty_err = parse_patterns("").expect_err("empty string must fail").to_string();
    assert!(empty_err.contains("at least one"), "{empty_err}");

    let blanks_err = parse_patterns(" , , ").expect_err("blank commas must fail").to_string();
    assert!(blanks_err.contains("at least one"), "{blanks_err}");

    let slash_err = parse_patterns("bad/char").expect_err("slash must fail").to_string();
    assert!(slash_err.contains("'/'"), "{slash_err}");

    let backslash_err = parse_patterns(r"bad\char")
        .expect_err("backslash must fail")
        .to_string();
    assert!(backslash_err.contains(r"'\\'"), "{backslash_err}");

    let space_err = parse_patterns("bad name").expect_err("space must fail").to_string();
    assert!(space_err.contains("' '"), "{space_err}");

    let overlong = "r".repeat(65);
    let len_err = parse_patterns(&overlong)
        .expect_err("65-byte pattern must fail")
        .to_string();
    assert!(len_err.contains("longer than 64"), "{len_err}");

    let too_many = vec!["r"; 33].join(",");
    let count_err = parse_patterns(&too_many)
        .expect_err("33 patterns must fail")
        .to_string();
    assert!(count_err.contains("at most 32"), "{count_err}");
}

#[test]
fn invalid_frontmatter_names_and_stems_are_rejected_without_stem_fallback() {
    let _env_guard = crate::storage::lock_test_env();
    let _sandbox = Sandbox::with_config("");
    let workspace = tempfile::tempdir().expect("workspace");
    let ws = workspace.path();

    // Explicit `name:` with `/`, `\`, leading `.`, or empty string must NOT fall back to the valid stem.
    write_file(
        &ws.join(".horon/rules/escape.md"),
        "---\nname: ../escape\n---\nshould skip\n",
    );
    write_file(
        &ws.join(".horon/rules/slash.md"),
        "---\nname: nested/rule\n---\nshould skip\n",
    );
    write_file(
        &ws.join(".horon/rules/backslash.md"),
        "---\nname: a\\b\n---\nshould skip\n",
    );
    write_file(
        &ws.join(".horon/rules/leading-dot.md"),
        "---\nname: .secret\n---\nshould skip\n",
    );
    write_file(
        &ws.join(".horon/rules/empty-name.md"),
        "---\nname: \"\"\n---\nshould skip\n",
    );

    // Invalid filename stems without explicit `name:` are also skipped.
    write_file(&ws.join(".horon/rules/.hidden.md"), "should skip");
    write_file(&ws.join(".horon/rules/bad space.md"), "should skip");

    // Valid explicit `name:` with `.` and `@` overrides the filename stem.
    write_file(
        &ws.join(".horon/rules/file-stem.md"),
        "---\nname: lang.rust@2024\n---\nvalid body\n",
    );

    let rules = effective_for_session(Some(ws), false);
    let names: Vec<&str> = rules.iter().map(|rule| rule.name.as_str()).collect();
    assert_eq!(names, vec!["lang.rust@2024"]);
    assert_eq!(&*rules[0].body().expect("valid body"), "valid body");
}

#[test]
fn lenient_frontmatter_recovers_broken_yaml_and_unclosed_delimiters() {
    let _env_guard = crate::storage::lock_test_env();
    let _sandbox = Sandbox::with_config("");
    let workspace = tempfile::tempdir().expect("workspace");
    let ws = workspace.path();

    // Invalid YAML (`globs: [unclosed: :` and unquoted colon in `description`) falls back line by line.
    write_file(
        &ws.join(".horon/rules/broken.mdc"),
        "---\ndescription: Rust style: async and error handling\nglobs: [src/**/*.rs, crates/**/*.rs\napply_to: tests/*.rs\ntrigger: always_on\nbroken: [unclosed: :\n---\nRecovered rule body\n",
    );

    // Unclosed `---` treats the whole file as markdown body with default metadata.
    write_file(
        &ws.join(".horon/rules/unclosed.md"),
        "---\nalwaysApply: true\nMissing closing fence",
    );

    let registry = RuleRegistry::load(Some(ws), false);

    let broken = registry.get("broken").expect("broken YAML rule recovered");
    assert!(broken.always_apply);
    assert_eq!(
        broken.description.as_deref(),
        Some("Rust style: async and error handling")
    );
    assert_eq!(
        broken.globs,
        vec![
            "src/**/*.rs".to_string(),
            "crates/**/*.rs".to_string(),
            "tests/*.rs".to_string(),
        ]
    );
    assert_eq!(&*broken.body().expect("broken body"), "Recovered rule body");

    let unclosed = registry.get("unclosed").expect("unclosed frontmatter rule kept");
    assert!(!unclosed.always_apply);
    assert_eq!(unclosed.description, None);
    assert!(unclosed.globs.is_empty());
    assert_eq!(
        &*unclosed.body().expect("unclosed body"),
        "---\nalwaysApply: true\nMissing closing fence"
    );
}

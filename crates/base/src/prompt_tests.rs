use super::*;

fn put_rule(root: &Path, rel: &str, content: impl AsRef<[u8]>) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn with_isolated_rules_env(test: impl FnOnce(&Path, &Path)) {
    let _guard = crate::storage::lock_test_env();
    let keys = ["HORON_HOME", NO_RULES_ENV, crate::rules::RULES_ALLOW_ENV];
    struct Restore([(&'static str, Option<std::ffi::OsString>); 3]);
    impl Drop for Restore {
        fn drop(&mut self) {
            for (k, v) in &mut self.0 {
                match v.take() {
                    Some(prev) => crate::env::set_var(k, prev),
                    None => crate::env::remove_var(k),
                }
            }
            crate::config::Config::invalidate_cache();
        }
    }
    let _restore = Restore(keys.map(|k| (k, std::env::var_os(k))));
    let (home, project) = (tempfile::TempDir::new().unwrap(), tempfile::TempDir::new().unwrap());
    crate::env::set_var("HORON_HOME", home.path());
    keys[1..].iter().for_each(crate::env::remove_var);
    crate::config::Config::invalidate_cache();
    test(home.path(), project.path());
}

#[test]
fn native_rules_render_sections_account_bytes_and_honor_session_roles() {
    with_isolated_rules_env(|home, project| {
        let main_fm = "---\nalwaysApply: true\nagents: [main]\n---\nProject alpha body\n";
        let global_fm = "---\nalwaysApply: true\n---\nGlobal always body\n";
        let sub_fm = "---\nalwaysApply: true\nagents: [sub]\n---\nSubagent worker contract\n";
        let zeta_fm =
            "---\ndescription: \"Rust\\n\\tlinting   rules\"\nglobs: [\"src/**/*.rs\", \"crates/**/*.rs\"]\n---\nZ\n";
        put_rule(project, "AGENTS.md", "AGENTS_MARKER");
        put_rule(project, ".horon/prompt-overlay.md", "OVERLAY_MARKER");
        put_rule(project, ".horon/rules/alpha.md", main_fm);
        put_rule(project, ".horon/RULES.md", "Sticky project body\n");
        put_rule(home, "rules/global-always.md", global_fm);
        put_rule(project, ".horon/rules/sub-only.md", sub_fm);
        put_rule(project, ".horon/rules/zeta.md", zeta_fm);
        put_rule(
            project,
            ".horon/rules/beta.md",
            format!("---\ndescription: \"{}\"\n---\nB\n", "ж".repeat(260)),
        );
        put_rule(project, ".horon/rules/plain.md", "Unlisted plain rule\n");

        let expected = format!(
            "# Rules\n\n### alpha\n\nProject alpha body\n\n### RULES@project\n\nSticky project body\n\n\
             ### global-always\n\nGlobal always body\n\n# Available Rules\n\n\
             Read a matching rule with the `read` tool at `rule://<name>` when its description or file globs fit the task:\n\n\
             - `rule://beta` - {}…\n- `rule://zeta` (applies to: `src/**/*.rs, crates/**/*.rs`) - Rust linting rules",
            "ж".repeat(239)
        );
        let (full, full_info) = build_system_prompt_full(None, &[], None, Some(project));
        let (split, split_info) = build_system_prompt_split(None, &[], None, Some(project));
        for prompt in [&full, &split.static_part] {
            assert!(prompt.contains(&expected), "{prompt}");
            assert!(!prompt.contains("rule://plain") && !prompt.contains("### plain"));
            assert!(!prompt.contains("Subagent worker contract"));
            assert!(prompt.find("AGENTS_MARKER").unwrap() < prompt.find("# Rules").unwrap());
            assert!(prompt.find("# Available Rules").unwrap() < prompt.find("OVERLAY_MARKER").unwrap());
        }
        for info in [full_info, split_info] {
            assert_eq!(info.rules_chars, expected.len());
            assert!(info.breakdown().contains(&("rules", expected.len(), "📏")));
            let sum =
                info.system_prompt_chars + info.project_agents_md_chars + expected.len() + info.prompt_overlay_chars;
            assert_eq!(info.prompt_prefix_chars(), sum);
        }

        crate::rules::register_session_role("role-main", false);
        crate::rules::register_session_role("role-sub", true);
        assert!(!crate::rules::session_is_subagent("role-main") && crate::rules::session_is_subagent("role-sub"));
        let mut sub_sources = StaticPromptSources::load_for_session(Some(project), true);
        let empty = (None, ContextInfo::default());
        let (sub, _) = build_system_prompt_split_with_snapshot(None, None, None, Some(project), &empty, &sub_sources);
        assert!(sub.static_part.contains("Subagent worker contract") && !sub.static_part.contains("### alpha"));

        put_rule(
            project,
            ".horon/rules/sub-only.md",
            "---\nalwaysApply: true\nagents: [sub]\n---\nUpdated subagent contract\n",
        );
        let (mid, _) = build_system_prompt_split_with_snapshot(None, None, None, Some(project), &empty, &sub_sources);
        assert_eq!(mid.static_part, sub.static_part);
        sub_sources.reload_rules(Some(project), true);
        let (next, _) = build_system_prompt_split_with_snapshot(None, None, None, Some(project), &empty, &sub_sources);
        assert!(next.static_part.contains("Updated subagent contract"));
    });
}

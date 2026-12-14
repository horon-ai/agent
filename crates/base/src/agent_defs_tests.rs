//! Tests for agent-definition discovery and `project > user > bundled` shadowing.

use super::{
    AgentDefinitionError, AgentDefinitionSource, compose_initial_message, discover, discover_from_roots, resolve,
};

/// A sandboxed `HORON_HOME`, so a test never reads the real `~/.horon/agents`.
///
/// The guard is held for the whole test: `HORON_HOME` is process-wide state.
struct Sandbox {
    _dir: tempfile::TempDir,
    _guard: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
}

impl Sandbox {
    fn new() -> Self {
        let guard = crate::storage::lock_test_env();
        let dir = tempfile::tempdir().expect("sandbox home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        Self {
            _dir: dir,
            _guard: guard,
            previous,
        }
    }

    /// `<home>/agents` - horon-agent's own definition directory.
    fn home_agents(&self) -> std::path::PathBuf {
        self._dir.path().join("agents")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

fn write_definition(directory: &std::path::Path, file: &str, body: &str) {
    std::fs::create_dir_all(directory).expect("create definition dir");
    std::fs::write(directory.join(file), body).expect("write definition");
}

fn scout_definition(directory: &std::path::Path) {
    write_definition(
        directory,
        "scout.md",
        "---\nname: scout\ndescription: Custom project scout\ntools: [read, agentgrep, ls]\n---\n\nInvestigate and report.\n",
    );
}

#[test]
fn project_definition_shadows_the_home_and_bundled_definitions() {
    let sandbox = Sandbox::new();
    let project = tempfile::tempdir().expect("project");
    scout_definition(&project.path().join(".horon/agents"));
    write_definition(
        &sandbox.home_agents(),
        "scout.md",
        "---\nname: scout\ndescription: Home scout\ntools: [bash]\n---\n\nHome body.\n",
    );

    let resolved = resolve("scout", Some(project.path())).expect("project definition wins");
    assert_eq!(resolved.source, AgentDefinitionSource::Project);
    assert_eq!(resolved.source.as_str(), "project");
    assert_eq!(resolved.description.as_deref(), Some("Custom project scout"));
    assert_eq!(resolved.prompt, "Investigate and report.");
    assert_eq!(
        resolved.tools,
        Some(vec!["read".to_string(), "agentgrep".to_string(), "ls".to_string()])
    );
}

#[test]
fn home_definition_shadows_bundled_when_the_project_has_none() {
    let sandbox = Sandbox::new();
    let project = tempfile::tempdir().expect("project");
    write_definition(
        &sandbox.home_agents(),
        "reviewer.md",
        "---\nname: reviewer\ndescription: Home diff reviewer\nmodel: gpt-5.5\neffort: high\n---\n\nReview.\n",
    );

    let resolved = resolve("reviewer", Some(project.path())).expect("home definition resolves");
    assert_eq!(resolved.source, AgentDefinitionSource::User);
    assert_eq!(resolved.source.as_str(), "user");
    assert_eq!(resolved.model.as_deref(), Some("gpt-5.5"));
    assert_eq!(resolved.effort.as_deref(), Some("high"));
    assert_eq!(resolved.tools, None);
}

#[test]
fn bundled_definitions_resolve_when_no_custom_directories_exist() {
    let _sandbox = Sandbox::new();
    let project = tempfile::tempdir().expect("project");

    let scout = resolve("scout", Some(project.path())).expect("bundled scout resolves");
    assert_eq!(scout.source, AgentDefinitionSource::Bundled);
    assert_eq!(scout.source.as_str(), "bundled");
    assert_eq!(scout.effort.as_deref(), Some("low"));
    assert_eq!(scout.model, None);
    let scout_tools = scout.tools.expect("scout carries an allow list");
    assert!(scout_tools.iter().any(|tool| tool == "read"));
    assert!(scout_tools.iter().any(|tool| tool == "irc"));
    assert!(
        !scout_tools
            .iter()
            .any(|tool| matches!(tool.as_str(), "write" | "edit" | "bash"))
    );

    let reviewer = resolve("reviewer", Some(project.path())).expect("bundled reviewer resolves");
    assert_eq!(reviewer.source, AgentDefinitionSource::Bundled);
    let reviewer_tools = reviewer.tools.expect("reviewer carries an allow list");
    assert!(reviewer_tools.iter().any(|tool| tool == "bash"));
    assert!(reviewer_tools.iter().any(|tool| tool == "irc"));
    assert!(
        !reviewer_tools
            .iter()
            .any(|tool| matches!(tool.as_str(), "write" | "edit"))
    );

    let security = resolve("security-reviewer", Some(project.path())).expect("bundled security-reviewer resolves");
    assert_eq!(security.source, AgentDefinitionSource::Bundled);
    let security_tools = security.tools.expect("security-reviewer carries an allow list");
    assert!(security_tools.iter().any(|tool| tool == "irc"));
    assert!(
        !security_tools
            .iter()
            .any(|tool| matches!(tool.as_str(), "write" | "edit" | "bash"))
    );
}

#[test]
fn unknown_name_reports_known_agents_and_custom_definition_paths() {
    let _sandbox = Sandbox::new();
    let project = tempfile::tempdir().expect("project");
    write_definition(
        &project.path().join(".horon/agents"),
        "auditor.md",
        "---\nname: auditor\ndescription: Custom auditor\n---\n\nAudit.\n",
    );

    let error = resolve("missing", Some(project.path())).expect_err("unknown name must fail");
    let AgentDefinitionError::Unknown { name, known } = &error else {
        panic!("expected an unknown-name error");
    };
    assert_eq!(name, "missing");
    assert_eq!(
        known,
        &vec![
            "auditor".to_string(),
            "reviewer".to_string(),
            "scout".to_string(),
            "security-reviewer".to_string(),
        ]
    );
    let message = error.to_string();
    assert!(
        message.contains("auditor, reviewer, scout, security-reviewer"),
        "got: {message}"
    );
    assert!(message.contains(".horon/agents/"), "got: {message}");
}

#[test]
fn a_definition_that_fails_to_parse_is_reported_even_when_a_bundled_role_matches() {
    let _sandbox = Sandbox::new();
    let project = tempfile::tempdir().expect("project");
    let definitions = project.path().join(".horon/agents");
    write_definition(
        &definitions,
        "broken.md",
        "---\nname: broken\ndescription: never closed\n",
    );
    write_definition(
        &definitions,
        "scout.md",
        "---\nname: scout\ndescription: broken override\n",
    );

    for bad_name in ["broken", "scout"] {
        let error = resolve(bad_name, Some(project.path())).expect_err("unparsable definition fails");
        assert!(
            matches!(error, AgentDefinitionError::Unreadable { ref name, .. } if name == bad_name),
            "expected an unreadable error for {bad_name}, got: {error:?}"
        );
    }
}

#[test]
fn discover_merges_project_user_and_bundled_in_order_and_skips_non_markdown() {
    let sandbox = Sandbox::new();
    let project = tempfile::tempdir().expect("project");
    let definitions = project.path().join(".horon/agents");
    scout_definition(&definitions);
    write_definition(&definitions, "ignored.txt", "not markdown\n");
    write_definition(
        &definitions,
        "broken.md",
        "---\nname: broken\ndescription: never closed\n",
    );
    write_definition(
        &sandbox.home_agents(),
        "reviewer.md",
        "---\nname: reviewer\ndescription: Home reviewer\n---\n\nReview.\n",
    );

    let listed = discover(Some(project.path()));
    let summary: Vec<(&str, AgentDefinitionSource)> = listed
        .iter()
        .map(|definition| (definition.name.as_str(), definition.source))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("reviewer", AgentDefinitionSource::User),
            ("scout", AgentDefinitionSource::Project),
            ("security-reviewer", AgentDefinitionSource::Bundled),
        ]
    );
}

#[test]
fn discover_from_roots_omits_project_tier_when_project_is_untrusted() {
    let sandbox = Sandbox::new();
    let project = tempfile::tempdir().expect("project");
    scout_definition(&project.path().join(".horon/agents"));
    write_definition(
        &sandbox.home_agents(),
        "reviewer.md",
        "---\nname: reviewer\ndescription: Home reviewer\n---\n\nReview.\n",
    );

    let untrusted = discover_from_roots(None, sandbox._dir.path());
    let summary: Vec<(&str, AgentDefinitionSource)> = untrusted
        .iter()
        .map(|definition| (definition.name.as_str(), definition.source))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("reviewer", AgentDefinitionSource::User),
            ("scout", AgentDefinitionSource::Bundled),
            ("security-reviewer", AgentDefinitionSource::Bundled),
        ]
    );
}

#[test]
fn comma_delimited_tools_and_composed_messages() {
    let _sandbox = Sandbox::new();
    let project = tempfile::tempdir().expect("project");
    write_definition(
        &project.path().join(".horon/agents"),
        "comma.md",
        "---\nname: comma\ntools: read, ls\n---\n\nRole.\n",
    );

    let resolved = resolve("comma", Some(project.path())).expect("comma form parses");
    assert_eq!(resolved.tools, Some(vec!["read".to_string(), "ls".to_string()]));

    assert_eq!(
        compose_initial_message("Role.", Some("Task".to_string())).as_deref(),
        Some("Role.\n\n---\n\nTask")
    );
    assert_eq!(
        compose_initial_message("", Some("Task".to_string())).as_deref(),
        Some("Task")
    );
    assert_eq!(compose_initial_message("Role.", None).as_deref(), Some("Role."));
}

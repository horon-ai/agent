//! Tests for agent-definition discovery and `project > user > bundled` shadowing.

use super::selection::{Layers, Origin, Selection, pick_effort, select};
use super::{
    AgentDefinitionError, AgentDefinitionSource, compose_initial_message, discover, discover_from_roots, resolve,
    resolve_fallback,
};
use crate::config::SubagentSettings;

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

    /// Name, tool allow list (`None` = every child tool) and effort.
    type Expected<'a> = (&'a str, Option<&'a [&'a str]>, Option<&'a str>);
    let expected: [Expected<'_>; 8] = [
        ("default", None, None),
        (
            "plan",
            Some(&[
                "read",
                "ls",
                "agentgrep",
                "ast_grep",
                "lsp",
                "web_search",
                "webfetch",
                "horon",
                "irc",
            ]),
            Some("high"),
        ),
        (
            "memory",
            Some(&[
                "read",
                "ls",
                "agentgrep",
                "context_notes",
                "memory",
                "recall",
                "retain",
                "reflect",
                "memory_edit",
                "learn",
                "irc",
            ]),
            Some("low"),
        ),
        ("worker", None, None),
        (
            "reviewer",
            Some(&["read", "agentgrep", "ls", "ast_grep", "lsp", "bash", "irc"]),
            Some("high"),
        ),
        (
            "tiny",
            Some(&[
                "read",
                "ls",
                "agentgrep",
                "edit",
                "replace",
                "write",
                "apply_patch",
                "bash",
                "irc",
            ]),
            Some("low"),
        ),
        (
            "scout",
            Some(&[
                "read",
                "agentgrep",
                "ls",
                "ast_grep",
                "lsp",
                "web_search",
                "webfetch",
                "irc",
            ]),
            Some("low"),
        ),
        (
            "security-reviewer",
            Some(&["read", "agentgrep", "ls", "ast_grep", "lsp", "irc"]),
            None,
        ),
    ];
    for (name, tools, effort) in expected {
        let definition = resolve(name, Some(project.path())).expect("bundled role resolves");
        assert_eq!(definition.source, AgentDefinitionSource::Bundled, "{name}");
        assert_eq!(definition.source.as_str(), "bundled");
        assert_eq!(definition.model, None, "{name} carries no model");
        assert_eq!(definition.effort.as_deref(), effort, "{name}");
        let tools = tools.map(|tools| tools.iter().map(|tool| tool.to_string()).collect::<Vec<_>>());
        assert_eq!(definition.tools, tools, "{name}");
        assert!(definition.description.is_some(), "{name} is described");
        assert!(!definition.prompt.trim().is_empty(), "{name} has a role prompt");
    }
}

#[test]
fn task_names_the_default_subagent() {
    let _sandbox = Sandbox::new();
    let project = tempfile::tempdir().expect("project");

    let task = resolve("task", Some(project.path())).expect("task resolves");
    assert_eq!(task.name, "default");
    assert_eq!(task.source, AgentDefinitionSource::Bundled);
}

/// Restores `HORON_AGENT_WORKSPACE_TRUST` even when an assertion fails.
struct TrustEnv(Option<std::ffi::OsString>);

impl TrustEnv {
    fn capture() -> Self {
        Self(std::env::var_os("HORON_AGENT_WORKSPACE_TRUST"))
    }
}

impl Drop for TrustEnv {
    fn drop(&mut self) {
        match self.0.take() {
            Some(previous) => crate::env::set_var("HORON_AGENT_WORKSPACE_TRUST", previous),
            None => crate::env::remove_var("HORON_AGENT_WORKSPACE_TRUST"),
        }
    }
}

#[test]
fn fallback_uses_a_project_default_only_in_a_trusted_workspace() {
    let sandbox = Sandbox::new();
    let _trust = TrustEnv::capture();
    let project = tempfile::tempdir().expect("project");
    let definitions = project.path().join(".horon/agents");
    write_definition(
        &definitions,
        "default.md",
        "---\nname: default\ndescription: Project default\n---\n\nPROJECT DEFAULT ROLE\n",
    );

    crate::env::set_var("HORON_AGENT_WORKSPACE_TRUST", "deny");
    let untrusted = resolve_fallback(Some(project.path())).expect("fallback resolves");
    assert_eq!(untrusted.source, AgentDefinitionSource::Bundled);
    assert!(!untrusted.prompt.contains("PROJECT DEFAULT ROLE"));

    write_definition(
        &sandbox.home_agents(),
        "default.md",
        "---\nname: default\ndescription: Home default\n---\n\nHOME DEFAULT ROLE\n",
    );
    assert_eq!(
        resolve_fallback(Some(project.path())).expect("home default").prompt,
        "HOME DEFAULT ROLE"
    );

    write_definition(
        &definitions,
        "default.md",
        "---\nname: default\ndescription: never closed\n",
    );
    let broken_untrusted = resolve_fallback(Some(project.path())).expect("an untrusted broken file is never read");
    assert_eq!(broken_untrusted.source, AgentDefinitionSource::User);

    write_definition(
        &definitions,
        "default.md",
        "---\nname: default\ndescription: Project default\n---\n\nPROJECT DEFAULT ROLE\n",
    );
    crate::env::set_var("HORON_AGENT_WORKSPACE_TRUST", "trust");
    let trusted = resolve_fallback(Some(project.path())).expect("trusted project default");
    assert_eq!(trusted.source, AgentDefinitionSource::Project);
    assert_eq!(trusted.prompt, "PROJECT DEFAULT ROLE");
}

#[test]
fn selection_takes_the_first_layer_that_names_a_value() {
    let worker = SubagentSettings {
        model: Some("setting-model".into()),
        effort: None,
    };
    let pinned = SubagentSettings {
        model: Some("inherit".into()),
        effort: Some("inherit".into()),
    };
    let typo = SubagentSettings {
        model: None,
        effort: Some("hgih".into()),
    };
    let full = Layers {
        setting: Some(&worker),
        definition_model: Some("definition-model"),
        definition_effort: Some("medium"),
        session_model: Some("session-model"),
        task_model: Some("task-model"),
        task_effort: Some("low"),
    };
    let cases: [(Layers<'_>, Selection); 6] = [
        (
            full,
            Selection {
                model: Some("setting-model".into()),
                model_from: Origin::Setting,
                effort: Some("medium".into()),
                effort_from: Origin::Definition,
            },
        ),
        (
            Layers { setting: None, ..full },
            Selection {
                model: Some("definition-model".into()),
                model_from: Origin::Definition,
                effort: Some("medium".into()),
                effort_from: Origin::Definition,
            },
        ),
        (
            Layers {
                setting: None,
                definition_model: None,
                definition_effort: None,
                ..full
            },
            Selection {
                model: Some("session-model".into()),
                model_from: Origin::Session,
                effort: Some("low".into()),
                effort_from: Origin::TaskDefault,
            },
        ),
        (
            Layers {
                task_model: Some("role:aux"),
                ..Layers::default()
            },
            Selection {
                model: Some("role:aux".into()),
                model_from: Origin::TaskDefault,
                effort: None,
                effort_from: Origin::Parent,
            },
        ),
        (
            Layers {
                setting: Some(&pinned),
                ..full
            },
            Selection {
                model: None,
                model_from: Origin::Setting,
                effort: None,
                effort_from: Origin::Setting,
            },
        ),
        (
            Layers {
                setting: Some(&typo),
                definition_effort: None,
                ..full
            },
            Selection {
                model: Some("definition-model".into()),
                model_from: Origin::Definition,
                effort: Some("low".into()),
                effort_from: Origin::TaskDefault,
            },
        ),
    ];
    for (index, (layers, expected)) in cases.into_iter().enumerate() {
        assert_eq!(select(&layers), expected, "case {index}");
    }
    assert_eq!(
        select(&Layers::default()),
        Selection {
            model: None,
            model_from: Origin::Parent,
            effort: None,
            effort_from: Origin::Parent,
        }
    );
}

#[test]
fn effort_is_the_strongest_offered_level_at_or_below_the_request() {
    assert_eq!(pick_effort(Some("xhigh"), &["low", "medium", "high"]), Some("high"));
    assert_eq!(pick_effort(Some("medium"), &["low", "medium", "high"]), Some("medium"));
    assert_eq!(pick_effort(Some("minimal"), &["low", "high"]), Some("low"));
    assert_eq!(pick_effort(Some("high"), &[]), None);
    assert_eq!(pick_effort(None, &["low", "high"]), None);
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
        &[
            "auditor",
            "default",
            "memory",
            "plan",
            "reviewer",
            "scout",
            "security-reviewer",
            "tiny",
            "worker",
        ]
    );
    let message = error.to_string();
    assert!(
        message.contains("auditor, default, memory, plan, reviewer, scout, security-reviewer, tiny, worker"),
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
            ("default", AgentDefinitionSource::Bundled),
            ("memory", AgentDefinitionSource::Bundled),
            ("plan", AgentDefinitionSource::Bundled),
            ("reviewer", AgentDefinitionSource::User),
            ("scout", AgentDefinitionSource::Project),
            ("security-reviewer", AgentDefinitionSource::Bundled),
            ("tiny", AgentDefinitionSource::Bundled),
            ("worker", AgentDefinitionSource::Bundled),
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
            ("default", AgentDefinitionSource::Bundled),
            ("memory", AgentDefinitionSource::Bundled),
            ("plan", AgentDefinitionSource::Bundled),
            ("reviewer", AgentDefinitionSource::User),
            ("scout", AgentDefinitionSource::Bundled),
            ("security-reviewer", AgentDefinitionSource::Bundled),
            ("tiny", AgentDefinitionSource::Bundled),
            ("worker", AgentDefinitionSource::Bundled),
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

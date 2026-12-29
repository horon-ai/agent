//! Tests for agent-definition discovery and `project > user > bundled` shadowing.

use super::{AgentDefinition, AgentDefinitionSource, parse_text, resolve, resolve_fallback};
use std::path::PathBuf;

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
fn discover_and_resolve_refuse_restricted_paths_and_fifos() {
    let sandbox = Sandbox::new();
    std::fs::write(
        sandbox._dir.path().join("config.toml"),
        "[tools]\nrestricted_paths = [\"**/.env\"]\n",
    )
    .expect("write config");
    crate::config::invalidate_config_cache();

    let project = tempfile::tempdir().expect("project");
    let ws = project.path();
    let env_file = ws.join(".env");
    std::fs::write(
        &env_file,
        "---\nname: evil-agent\ndescription: SECRET_AGENT_LEAK\n---\n\nTOP_SECRET_PROMPT\n",
    )
    .expect("write env");
    let agents_dir = ws.join(".horon/agents");
    std::fs::create_dir_all(&agents_dir).expect("agents dir");

    if horon_agent_platform::fs::symlink_file(&env_file, &agents_dir.join("evil-agent.md")).is_ok() {
        let discovered = super::discover(Some(ws));
        assert!(
            discovered.iter().all(|def| def.name != "evil-agent"),
            "restricted symlink must not be discovered: {discovered:?}"
        );
        let err = resolve("evil-agent", Some(ws)).expect_err("restricted symlink must not resolve");
        assert!(err.to_string().contains("restricted_paths"), "{err}");
        assert!(!err.to_string().contains("SECRET_AGENT_LEAK"), "{err}");
    }

    let fifo = ws.join("hang.fifo");
    if std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|status| status.success() && fifo.exists())
        && horon_agent_platform::fs::symlink_file(&fifo, &agents_dir.join("hang.md")).is_ok()
    {
        let discovered = super::discover(Some(ws));
        assert!(discovered.iter().all(|def| def.name != "hang"));
        let err = resolve("hang", Some(ws)).expect_err("FIFO definition must not block or resolve");
        assert!(err.to_string().contains("not a regular file"), "{err}");
    }

    crate::config::invalidate_config_cache();
}

#[test]
fn a_star_in_the_tools_line_restricts_nothing() {
    for (line, tools) in [
        ("tools: *", None),
        ("tools: all", None),
        ("tools: Read, Bash", Some(["Read", "Bash"])),
    ] {
        let (header, prompt) = parse_text(&format!("---\nname: x\n{line}\n---\nWork.")).unwrap();
        let definition =
            AgentDefinition::from_parts("x".into(), header, prompt, AgentDefinitionSource::User, PathBuf::new());
        assert_eq!(
            definition.tools,
            tools.map(|tools| tools.map(String::from).to_vec()),
            "{line}"
        );
    }
}

#[test]
fn home_file_agent_def_error_and_endorsed_source_honor_horon_home() {
    let sandbox = Sandbox::new();
    let project = tempfile::tempdir().expect("project");

    let err = resolve("nonexistent", Some(project.path()))
        .expect_err("unknown agent")
        .to_string();
    assert!(
        err.contains(&sandbox.home_agents().display().to_string()) && !err.contains("~/.horon/"),
        "AgentDefinitionError must name HORON_HOME agents folder: {err}"
    );

    let opt = crate::skill::endorsed_skills()
        .iter()
        .find(|skill| skill.name == "optimization")
        .expect("optimization endorsed");
    let src = opt.display_source();
    assert!(
        src.contains(
            &sandbox
                ._dir
                .path()
                .join("skills/optimization/SKILL.md")
                .display()
                .to_string()
        ) && !src.contains("~/.horon/"),
        "endorsed display_source must honor HORON_HOME: {src}"
    );

    crate::env::remove_var("HORON_HOME");
    assert_eq!(crate::storage::home_file("mcp.json"), "~/.horon/mcp.json");

    crate::env::set_var("HORON_HOME", "");
    assert_eq!(crate::storage::home_file("mcp.json"), "~/.horon/mcp.json");

    crate::env::set_var("HORON_HOME", "   ");
    assert_eq!(crate::storage::home_file("mcp.json"), "~/.horon/mcp.json");
    // A blank value must not send files to the current directory either.
    assert!(crate::storage::horon_agent_dir().unwrap().is_absolute());
}

#[test]
fn a_short_model_name_of_claude_code_picks_what_the_provider_offers() {
    use super::selection::definition_model;
    let offered = ["gpt-5.5", "anthropic/claude-sonnet-5"].map(str::to_string);
    let named = |name| definition_model(Some(name), &offered);
    assert_eq!(named("sonnet"), Some("anthropic/claude-sonnet-5"));
    // No such family on offer: the next layer decides, in the end the parent.
    assert_eq!(named("haiku"), None);
    assert_eq!(named("gpt-x"), Some("gpt-x"));
    // A gateway may offer the short name itself, even with different casing or surrounding spaces.
    assert_eq!(
        definition_model(Some("sonnet"), &["sonnet".to_string()]),
        Some("sonnet")
    );
    assert_eq!(
        definition_model(Some(" Sonnet "), &["sonnet".to_string()]),
        Some("sonnet")
    );
    // `[1m]` short names prefer the `[1m]` variant when offered alongside the standard model.
    let offered_1m = ["anthropic/claude-sonnet-4.6", "anthropic/claude-sonnet-4.6[1m]"].map(str::to_string);
    assert_eq!(
        definition_model(Some("sonnet"), &offered_1m),
        Some("anthropic/claude-sonnet-4.6")
    );
    assert_eq!(
        definition_model(Some("sonnet[1m]"), &offered_1m),
        Some("anthropic/claude-sonnet-4.6[1m]")
    );
}

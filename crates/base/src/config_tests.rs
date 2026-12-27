use super::{ApprovalMode, Config, SwarmSpawnMode, ToolConfig, config};
use std::ffi::OsString;
fn restore_env_var(key: &str, previous: Option<OsString>) {
    if let Some(previous) = previous {
        crate::env::set_var(key, previous);
    } else {
        crate::env::remove_var(key);
    }
}

#[test]
fn parallel_tools_and_loop_guard_feature_defaults_and_parse() {
    let defaults = Config::default().features;
    assert!(defaults.parallel_tools);
    assert!(defaults.loop_guard);

    let cfg: Config = toml::from_str("[features]\nparallel_tools = false\nloop_guard = false\n")
        .expect("features.parallel_tools and features.loop_guard should parse");
    assert!(!cfg.features.parallel_tools);
    assert!(!cfg.features.loop_guard);

    // An unrelated [features] key must not disturb either toggle's default.
    let other: Config = toml::from_str("[features]\nswarm = false\n").expect("an unrelated features key should parse");
    assert!(other.features.parallel_tools);
    assert!(other.features.loop_guard);
}

/// The editor's surface is exactly this list: a tool that silently joins it
/// widens what the editor's sessions can do, and one that drops out breaks the
/// plan and question surfaces the client renders. The open default surface,
/// irc and the checkpoint pair included, belongs to `core` and never joins it.
#[test]
fn acp_profile_is_exact_twelve() {
    let cfg = ToolConfig {
        profile: "acp".to_string(),
        ..ToolConfig::default()
    };
    let mut allowed: Vec<String> = cfg.allowed_tools().expect("acp is an allow-list").into_iter().collect();
    allowed.sort();

    assert_eq!(
        allowed,
        [
            "agentgrep",
            "apply_patch",
            "ask",
            "bash",
            "batch",
            "edit",
            "ls",
            "mcp",
            "read",
            "replace",
            "todo",
            "write",
        ]
    );
}

#[test]
fn test_generated_default_config_has_expected_user_defaults() {
    let _guard = crate::storage::lock_test_env();
    let prev_home = std::env::var_os("HORON_HOME");
    let dir = tempfile::TempDir::new().expect("tempdir");
    crate::env::set_var("HORON_HOME", dir.path());

    let path = Config::create_default_config_file().expect("create default config file");
    let content = std::fs::read_to_string(path).expect("read default config file");

    assert!(
        content.contains("openai_reasoning_effort = \"low\""),
        "generated default config should use low OpenAI reasoning effort"
    );
    assert!(
        content.contains("openai_service_tier = \"priority\""),
        "generated default config should enable OpenAI fast mode"
    );
    assert!(
        content.contains("[tools]") && content.contains("profile = \"core\""),
        "generated default config should document tool profiles"
    );
    assert!(
        content.contains("[acp]") && content.contains("tool_profile = \"acp\""),
        "generated default config should document ACP profile settings"
    );
    assert!(
        content.contains("[agents]") && content.contains("swarm_spawn_mode = \"inline\""),
        "generated default config should document agent spawn defaults"
    );
    assert!(
        content.contains("memory_model = \"gpt-5.6-luna\"") && content.contains("reasoning effort \"none\""),
        "generated default config should document the Luna memory sidecar default"
    );

    for key in [
        "foreign_rules = false",
        "foreign_rules_mode = \"rulebook\"",
        "crash_bundles = true",
        "stream_rules = false",
        "turn_recovery = \"conservative\"",
        "redo = true",
        "edit_mode = \"hashline\"",
        "ast_tools = true",
        "read_summary = false",
        "edit_fuzzy = false",
        "managed_skills = true",
        "context_notes = true",
        "block_auto_generated = true",
        "lsp = true",
        "edit_diagnostics = \"running\"",
        "debug = true",
        "codemode = true",
        "eval = true",
        "checkpoint = true",
        "irc = true",
        "bash_pty = \"auto\"",
        "ask_policy = \"recommended\"",
        "plan_mode = false",
        "bash_session_cwd = true",
        "bash_non_interactive_env = true",
        "bash_interceptor = \"off\"",
        "bash_patterns",
        "git_guard = false",
        "approval_mode",
        "aux_completion = false",
        "secrets_mode = \"off\"",
        "dual_confirm_classes",
        "[tools.load_mode]",
        "[browser]",
        "[sandbox]",
        "HORON_AGENT_JOBS_ARTIFACT_RETENTION",
        "HORON_AGENT_WORKSPACE_TRUST",
    ] {
        assert!(
            content.contains(key),
            "generated default config should document `{key}`"
        );
    }
    assert!(
        !content.contains("VCR_"),
        "generated default config must not document the test-only VCR_* variables"
    );

    // The generated file must always be valid TOML for the current Config schema.
    let parsed: Config = toml::from_str(&content).expect("generated default config should parse as Config");
    assert_eq!(parsed.tools.approval_mode.as_str(), "yolo");
    assert_eq!(parsed.agents.swarm_spawn_mode, SwarmSpawnMode::Inline);
    assert!(
        parsed.display.show_thinking,
        "freshly created user config should request model reasoning"
    );
    assert_eq!(
        parsed.display.reasoning_display(),
        horon_agent_config_types::ReasoningDisplayMode::Full,
        "freshly created user config should show the full reasoning trace"
    );

    if let Some(prev) = prev_home {
        crate::env::set_var("HORON_HOME", prev);
    } else {
        crate::env::remove_var("HORON_HOME");
    }
}

#[test]
fn cached_external_auth_trust_observes_manual_revocation() {
    let _guard = crate::storage::lock_test_env();
    let prev_home = std::env::var_os("HORON_HOME");
    let dir = tempfile::TempDir::new().expect("tempdir");
    crate::env::set_var("HORON_HOME", dir.path());
    Config::invalidate_cache();

    let auth_file = dir.path().join("external-auth.json");
    std::fs::write(&auth_file, "{}\n").expect("write external auth file");
    Config::allow_external_auth_source_for_path("test_source", &auth_file).expect("trust external auth path");
    assert!(Config::external_auth_source_allowed_for_path_cached(
        "test_source",
        &auth_file
    ));

    let path = Config::path().expect("config path");
    std::fs::write(
        &path,
        "[auth]\ntrusted_external_source_paths = []\n# manually revoked\n",
    )
    .expect("manually revoke external auth trust");

    assert!(!Config::external_auth_source_allowed_for_path_cached(
        "test_source",
        &auth_file
    ));

    restore_env_var("HORON_HOME", prev_home);
    Config::invalidate_cache();
}

impl Config {}

#[test]
fn cli_config_save_round_trips_desktop_tables() {
    let _guard = crate::storage::lock_test_env();
    let prev_home = std::env::var_os("HORON_HOME");
    let dir = tempfile::TempDir::new().expect("tempdir");
    crate::env::set_var("HORON_HOME", dir.path());
    Config::invalidate_cache();

    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[display]\nemoji = false\n\n[desktop.voice]\nglobal_hold = true\n\
         global_devices = [\"/dev/input/event3\"]\n\n[desktop.appearance]\ntheme = \"warm-neutral\"\n",
    )
    .unwrap();

    // A CLI read-modify-write must not drop Desktop-owned settings.
    Config::set_default_model(Some("gpt-test"), None).expect("save");
    let saved: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let desktop = saved["desktop"].as_table().expect("desktop table kept");
    assert_eq!(desktop["voice"]["global_hold"].as_bool(), Some(true));
    assert_eq!(
        desktop["voice"]["global_devices"][0].as_str(),
        Some("/dev/input/event3")
    );
    assert_eq!(desktop["appearance"]["theme"].as_str(), Some("warm-neutral"));

    // Configs without Desktop tables stay free of an empty [desktop] header.
    std::fs::write(&path, "[display]\nemoji = false\n").unwrap();
    Config::set_default_model(Some("gpt-test"), None).expect("save");
    assert!(!std::fs::read_to_string(&path).unwrap().contains("[desktop"));

    restore_env_var("HORON_HOME", prev_home);
    Config::invalidate_cache();
}

#[test]
fn a_file_that_breaks_keeps_the_settings_in_force() {
    let _guard = crate::storage::lock_test_env();
    let prev_home = std::env::var_os("HORON_HOME");
    let dir = tempfile::TempDir::new().expect("tempdir");
    crate::env::set_var("HORON_HOME", dir.path());
    let path = dir.path().join("config.toml");
    let mut modes = Vec::new();
    for text in [
        "[tools]\napproval_mode = \"all\"\n",
        "[tools\napproval_mode = \"all\"\n",
        "[tools]\napproval_mode = \"write\"\n",
    ] {
        std::fs::write(&path, text).unwrap();
        Config::invalidate_cache();
        modes.push(config().tools.approval_mode);
    }
    restore_env_var("HORON_HOME", prev_home);
    Config::invalidate_cache();
    assert_eq!(modes, [ApprovalMode::All, ApprovalMode::All, ApprovalMode::Write]);
}

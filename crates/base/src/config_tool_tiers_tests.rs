use super::{CORE_TOOL_PROFILE, ToolConfig};
#[test]
fn tool_config_core_profile_reaches_every_builtin_tool() {
    let cfg = ToolConfig {
        profile: CORE_TOOL_PROFILE.to_string(),
        ..ToolConfig::default()
    };
    // Default ambient switches, not a developer's `~/.horon`: plan mode,
    // clientless approvals, IRC and checkpoints each join a restricted list.
    let allowed = cfg
        .selection_with_ambient(&crate::config::AmbientConfig::default())
        .allowed_tools
        .expect("core profile is an allow-list");

    // The kept set: file, shell, search, web, skill, mcp, monitor, undo, ask.
    for kept in [
        "bash",
        "read",
        "write",
        "edit",
        "replace",
        "apply_patch",
        "undo",
        "ask",
        "agentgrep",
        "ls",
        "webfetch",
        "web_search",
        "manage_skill",
        "mcp",
        "monitor",
        "todo",
        "session_search",
        "swarm",
    ] {
        assert!(allowed.contains(kept), "core profile must keep {kept}");
    }
    assert!(
        allowed.contains("manage_skill") && allowed.contains("mcp"),
        "core profile must keep the skill and mcp tools registered"
    );

    // The open surface: everything else this build constructs, reached through
    // the dispatcher, plus the pair and bus their switches join.
    for kept in [
        "ast_edit",
        "ast_grep",
        "batch",
        "task",
        "wait",
        "checkpoint",
        "browser",
        "codemode",
        "context_notes",
        "conversation_search",
        "debug",
        "eval",
        "generate_image",
        "goal",
        "horon",
        "irc",
        "lsp",
        "memory",
        "new_context",
        "redo",
        "rewind",
        "toolbox",
    ] {
        assert!(allowed.contains(kept), "the default core surface must reach {kept}");
    }

    // Mode-only and internal tools stay out until their own condition holds.
    for off in ["schedule", "invalid", "request_permission", "submit_plan"] {
        assert!(!allowed.contains(off), "core profile must exclude {off}");
    }

    // Counted so a stray addition cannot widen the default silently: the two
    // constant lists, the switch-joined irc and checkpoint pair, the dispatcher.
    assert_eq!(
        allowed.len(),
        18 + 18 + 3 + 1,
        "core profile is the two tool lists plus irc, checkpoint/rewind, and the dispatcher"
    );
}

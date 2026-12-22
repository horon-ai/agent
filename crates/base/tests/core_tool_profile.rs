//! Behavioral check for the headless core tool profile (IS-4).
//!
//! Lives as an integration test so it compiles and runs independently of the
//! `horon-agent-base` unit-test lib, and so it exercises the profile through the
//! public API a caller actually uses.

use horon_agent_base::config::{CORE_TOOL_PROFILE, TOOLBOX_TOOL, ToolConfig};

/// The open headless default, as `AGENTS.md` states it: every built-in tool
/// this build constructs, the dispatcher, and the `irc` bus and checkpoint pair
/// their switches join. Most of it is listed rather than sent eagerly; this
/// test is about reach.
const KEEP: &[&str] = &[
    "agentgrep",
    "apply_patch",
    "ask",
    "ast_edit",
    "ast_grep",
    "bash",
    "batch",
    "browser",
    "checkpoint",
    "codemode",
    "context_notes",
    "conversation_search",
    "debug",
    "edit",
    "eval",
    "generate_image",
    "goal",
    "horon",
    "irc",
    "ls",
    "lsp",
    "manage_skill",
    "mcp",
    "memory",
    "monitor",
    "new_context",
    "read",
    "redo",
    "replace",
    "rewind",
    "schedule",
    "session_search",
    "swarm",
    "task",
    "todo",
    "toolbox",
    "undo",
    "wait",
    "web_search",
    "webfetch",
    "write",
];

/// Tools the core profile still refuses: per-session and mode-only tools that
/// join only when their own condition holds, and operator surfaces that only
/// the `full` profile carries.
const DROP: &[&str] = &[
    "selfdev",
    "desktop_selfdev",
    "compile_remote",
    "invalid",
    "request_permission",
    "submit_plan",
];

#[test]
fn core_profile_keeps_exactly_the_headless_tool_set() {
    let cfg = ToolConfig {
        profile: CORE_TOOL_PROFILE.to_string(),
        ..ToolConfig::default()
    };
    let allowed = cfg.allowed_tools().expect("core profile is an allow-list");

    let mut names: Vec<&str> = allowed.iter().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(names, KEEP, "core profile must reach exactly the open default surface");
    assert!(allowed.contains(TOOLBOX_TOOL), "core profile must reach the dispatcher");
    for dropped in DROP {
        assert!(!allowed.contains(*dropped), "core profile must not expose {dropped}");
    }
}

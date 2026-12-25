//! The default `core` tool surface: which built-in tools it reaches and which
//! of them it sends eagerly.

use super::{ApprovalMode, CHECKPOINT_TOOLS, CORE_TOOL_PROFILE, Config, IRC_TOOL, SecretsMode};

/// Tools exposed by [`CORE_TOOL_PROFILE`](super::CORE_TOOL_PROFILE).
///
/// Every built-in tool this build has is reachable in the default profile: this
/// constant plus [`CORE_DISCOVERABLE_TOOLS`] plus [`TOOLBOX_TOOL`](super::TOOLBOX_TOOL). Only
/// mode-only and per-session tools stay out: `invalid`,
/// `request_permission`, `submit_plan`, and the ambient cycle tools. `irc`,
/// `checkpoint`, and `rewind` join through their own switches; a tool whose
/// switch is off is never registered, and `[tools] enabled`/`disabled` and
/// `[tools.load_mode]` still remove any of them. `manage_skill` is the registry
/// key for the skill tool (`resolve_tool_name` maps `skill` and the old name
/// `skill_manage` to it, and `websearch` to `web_search`); `mcp` is the
/// wildcard covering every `mcp__server__tool` plus the fixed
/// `mcp_search`/`mcp_call` surface.
///
/// The list is the reachability contract, not the eager surface: a `core`
/// listing sends only [`ESSENTIAL_TOOLS`] eagerly and names the rest in its
/// system prompt, where `toolbox` reaches them; others send all of them.
pub const CORE_TOOLS: &[&str] = &[
    "bash",
    "read",
    "write",
    "edit",
    "replace",
    "apply_patch",
    "agentgrep",
    "ls",
    "webfetch",
    "web_search",
    "manage_skill",
    "mcp",
    "monitor",
    "undo",
    "ask",
    "todo",
    "session_search",
    "swarm",
];

/// Built-in tools the default profile reaches only through `toolbox`.
///
/// The default surface is open: these join the `core` allow-list beside
/// [`CORE_TOOLS`] and are listed in the session's system prompt instead of
/// paying for their schemas in the cached prefix. Each one is still gated by the
/// switch that registers it (`eval`, `redo`, `ast_tools`,
/// `lsp`, `debug`, `browser`, `context_notes`, `checkpoint`, `codemode`, and the model roles
/// `generate_image` needs), by `[tools] disabled`, and
/// by `[tools.load_mode]`, so any of them can be removed without touching the
/// others. `irc`, `checkpoint`, and `rewind` are absent on purpose: they join
/// the `core` list only through their own switches
/// (`config/tool_selection.rs`), while the tier resolver still knows them, so a
/// joined tool arrives listed rather than eager in a core session.
pub const CORE_DISCOVERABLE_TOOLS: &[&str] = &[
    "ast_edit",
    "ast_grep",
    "batch",
    "browser",
    "codemode",
    "context_notes",
    "conversation_search",
    "debug",
    "eval",
    "generate_image",
    "goal",
    "horon",
    "lsp",
    "memory",
    "new_context",
    "redo",
    "schedule",
    "task",
    "wait",
];

/// Tools a `core`-listed session keeps eager.
///
/// These are the tools almost every coding turn touches, so their schemas stay
/// in the cached prefix. The other reachable entries are listed by name in the
/// system prompt and called through `toolbox`; an operator who wants one
/// of them eager again sets `[tools.load_mode] <tool> = "essential"`. `eval`
/// is not here because its schema is only worth sending when a Python
/// interpreter exists on PATH; the session resolves that at start-up.
pub const ESSENTIAL_TOOLS: &[&str] = &[
    "read",
    "write",
    "edit",
    "apply_patch",
    "bash",
    "ls",
    "agentgrep",
    "todo",
    "task",
    "wait",
    "web_search",
    "webfetch",
];

/// Whether a tool belongs to the discoverable part of the default `core`
/// surface: [`CORE_DISCOVERABLE_TOOLS`] plus the switch-joined `irc`,
/// `checkpoint`, and `rewind` (everything outside [`CORE_TOOLS`]).
pub(super) fn is_core_discoverable(name: &str) -> bool {
    CORE_DISCOVERABLE_TOOLS.contains(&name) || name == IRC_TOOL || CHECKPOINT_TOOLS.contains(&name)
}

/// Every name a tool profile setting accepts, aliases included.
const TOOL_PROFILES: &[&str] = &[
    CORE_TOOL_PROFILE,
    "full",
    "acp",
    "minimal",
    "lite",
    "small",
    "none",
    "off",
    "disabled",
];

/// `value` when it names a tool profile, or is empty and so selects none.
///
/// # Errors
/// Lists the names, for a value that is neither.
pub fn parse_tool_profile(value: &str) -> anyhow::Result<String> {
    let profile = value.trim();
    anyhow::ensure!(
        profile.is_empty() || TOOL_PROFILES.iter().any(|name| profile.eq_ignore_ascii_case(name)),
        "unknown tool profile \"{profile}\"; use core, full, acp, minimal (or lite), or none"
    );
    Ok(profile.to_string())
}

/// Values in `document` that decide what a session may do and that this
/// version does not know. The loader reads each one as its restrictive
/// choice, so the file has to say what was meant.
pub(super) fn unknown_access_values(document: &toml::Value) -> Vec<String> {
    let text = |table: &str, key: &str| document.get(table)?.get(key)?.as_str();
    let mut unknown = Vec::new();
    for (table, key) in [("tools", "profile"), ("acp", "tool_profile")] {
        if let Some(Err(error)) = text(table, key).map(parse_tool_profile) {
            unknown.push(format!("{table}.{key}: {error}"));
        }
    }
    if let Some(mode) = text("tools", "approval_mode").filter(|mode| ApprovalMode::parse(mode).is_none()) {
        unknown.push(format!(
            "tools.approval_mode: unknown mode \"{mode}\"; use yolo, off, write or all"
        ));
    }
    if let Some(mode) = text("tools", "secrets_mode").filter(|mode| SecretsMode::parse(mode).is_none()) {
        unknown.push(format!(
            "tools.secrets_mode: unknown mode \"{mode}\"; use off, obfuscate or block"
        ));
    }
    unknown
}

impl Config {
    /// Give a tool profile nobody defined the default surface instead of every
    /// tool: a misspelled name must not widen a session.
    pub(super) fn settle_tool_profiles(&mut self) {
        for (key, profile, default) in [
            ("tools.profile", &mut self.tools.profile, CORE_TOOL_PROFILE),
            ("acp.tool_profile", &mut self.acp.tool_profile, "acp"),
        ] {
            if let Err(error) = parse_tool_profile(profile) {
                crate::logging::warn(&format!("{key}: {error}. Using \"{default}\""));
                *profile = default.to_string();
            }
        }
    }
}

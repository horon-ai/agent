//! Name matching shared by the registry, the SDK overlay, and profile code.
//!
//! These helpers decide whether an allow-list or a disable-list admits a tool
//! name, including the umbrella `mcp` entry and the fixed discovery tools.

use std::collections::HashSet;

pub(crate) fn tool_name_is_allowed(allowed: &HashSet<String>, name: &str) -> bool {
    allowed.contains(name)
        || (allowed.contains("mcp") && is_mcp_tool_name(name))
        || (is_fixed_mcp_tool(name) && allowed.iter().any(|tool| tool.starts_with("mcp__")))
}

pub(crate) fn tool_name_is_disabled(disabled: &HashSet<String>, name: &str) -> bool {
    disabled.contains(name)
        || (disabled.contains("mcp") && is_mcp_tool_name(name))
        // `mcp__<server>` names every tool of that server.
        || (name.starts_with("mcp__")
            && disabled.iter().any(|entry| {
                entry.starts_with("mcp__") && name.strip_prefix(entry).is_some_and(|rest| rest.starts_with("__"))
            }))
}

/// Whether `disabled` disables the entire MCP server `server` (original
/// configured name, preserving hyphens/dots/case rather than sanitized aliases).
pub(crate) fn mcp_server_is_disabled(disabled: &HashSet<String>, server: &str) -> bool {
    disabled.contains("mcp")
        || disabled
            .iter()
            .any(|entry| entry.strip_prefix("mcp__").is_some_and(|rest| rest == server))
}

/// Whether `disabled` disables an MCP tool identified by its original
/// `(server, raw)` identity (`mcp__<server>` or `mcp__<server>__<raw>`).
pub(crate) fn mcp_identity_is_disabled(disabled: &HashSet<String>, server: &str, raw: &str) -> bool {
    mcp_server_is_disabled(disabled, server)
        || disabled.iter().any(|entry| {
            entry
                .strip_prefix("mcp__")
                .and_then(|rest| rest.strip_prefix(server))
                .and_then(|rest| rest.strip_prefix("__"))
                .is_some_and(|tool| tool == raw)
        })
}

pub(crate) fn is_fixed_mcp_tool(name: &str) -> bool {
    matches!(name, "mcp_search" | "mcp_call")
}

pub(crate) fn is_mcp_tool_name(name: &str) -> bool {
    name == "mcp" || name.starts_with("mcp__") || is_fixed_mcp_tool(name)
}

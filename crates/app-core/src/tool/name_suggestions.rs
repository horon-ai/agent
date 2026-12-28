use super::{McpConnection, Registry, Tool, ToolRejected};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The tool that does what `requested` does in another agent, and how to call
/// it. For names whose arguments do not carry over; the others are aliases in
/// `resolve_tool_name`. A hint names that one tool only: the session may hide
/// the rest.
fn counterpart(requested: &str, available: &[&str]) -> Option<&'static str> {
    let plain: String = requested
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|letter| letter.to_ascii_lowercase())
        .collect();
    match plain.as_str() {
        "exitplanmode" if available.contains(&"submit_plan") => {
            Some("To leave plan mode, use submit_plan with `plan`.")
        }
        "enterplanmode" if available.contains(&"submit_plan") => {
            Some("Plan mode is available in this session; write your plan and finish with submit_plan.")
        }
        "exitplanmode" | "enterplanmode" if available.contains(&"ask") => {
            Some("There is no plan mode in this session; say the plan, or use ask to settle a choice.")
        }
        _ => {
            let (tool, how) = match plain.as_str() {
                "glob" | "filesearch" | "findfiles" | "globfilesearch" => (
                    "agentgrep",
                    "To find files by name, use agentgrep with mode \"find\" and `glob`.",
                ),
                "codebasesearch" | "semanticsearch" => (
                    "agentgrep",
                    "To find code by what it does, use agentgrep with mode \"locate\" and `query`.",
                ),
                "bashoutput" | "taskoutput" | "agentoutput" | "getterminaloutput" => (
                    "wait",
                    "To read what a background task printed, use wait with action \"output\" and `task_id`.",
                ),
                "killshell" | "killbash" | "taskstop" => (
                    "wait",
                    "To stop a background task, use wait with action \"cancel\" and `task_id`.",
                ),
                "updateplan" => ("todo", "Use todo with `todos`, each with `content` and `status`."),
                _ => return None,
            };
            available.contains(&tool).then_some(how)
        }
    }
}

impl Registry {
    /// Error for a name outside the session's allow-list. A name that no active
    /// tool has is answered with the tools the session does have, because "not
    /// allowed" would send the model looking for a permission.
    pub(crate) fn not_allowed_error(
        &self,
        allowed: &HashSet<String>,
        disabled: &HashSet<String>,
        name: &str,
    ) -> anyhow::Error {
        if let Ok(tools) = self.tools.try_read() {
            return self.not_allowed_error_with_tools(&tools, allowed, disabled, name);
        }
        let resolved = Self::resolve_tool_name(name);
        ToolRejected(format!("Tool '{resolved}' is not allowed")).into()
    }

    pub(super) async fn not_allowed_error_async(
        &self,
        allowed: &HashSet<String>,
        disabled: &HashSet<String>,
        name: &str,
    ) -> anyhow::Error {
        let tools = self.tools.read().await;
        self.not_allowed_error_with_tools(&tools, allowed, disabled, name)
    }

    fn not_allowed_error_with_tools(
        &self,
        tools: &HashMap<String, Arc<dyn Tool>>,
        allowed: &HashSet<String>,
        disabled: &HashSet<String>,
        name: &str,
    ) -> anyhow::Error {
        let resolved = Self::resolve_tool_name(name);
        let overlay = self.session_mcp();
        if Self::visible_tool(tools, overlay.as_ref(), resolved).is_none() || self.is_lazy_inactive(resolved) {
            let mut available: Vec<String> = Self::visible_tools(tools, overlay.as_ref())
                .map(|(known, _)| known)
                .filter(|known| {
                    self.tool_is_allowed(allowed, known)
                        && !self.tool_is_disabled(disabled, known)
                        && !self.is_lazy_inactive(known)
                })
                .cloned()
                .collect();
            available.sort_unstable();
            return self.unknown_tool_error_inner(name, &available, false);
        }
        ToolRejected(format!("Tool '{resolved}' is not allowed")).into()
    }

    /// Error for a name that resolves to no callable tool.
    pub(super) fn unknown_tool_error(&self, requested: &str, available: &[String]) -> anyhow::Error {
        self.unknown_tool_error_inner(requested, available, true)
    }

    fn unknown_tool_error_inner(
        &self,
        requested: &str,
        available: &[String],
        include_mcp_hints: bool,
    ) -> anyhow::Error {
        let names: Vec<&str> = available.iter().map(String::as_str).collect();
        let suggestions = Self::closest_tool_names(requested, &names);
        let mut msg = format!("Unknown tool: {requested}.");
        if let Some(how) = counterpart(requested, &names) {
            msg.push_str(&format!(" {how}"));
        } else if !suggestions.is_empty() {
            msg.push_str(&format!(" Did you mean: {}?", suggestions.join(", ")));
        }
        if names.is_empty() {
            msg.push_str(" Available tools: none.");
        } else {
            msg.push_str(&format!(" Available tools: {}.", names.join(", ")));
        }
        if include_mcp_hints {
            let index = self.mcp_policy.read().unwrap_or_else(|e| e.into_inner());
            for (server, connection) in &index.connections {
                if requested.starts_with(&crate::mcp::dispatch_name(server, "")) {
                    msg.push_str(&match connection {
                        McpConnection::Connected => continue,
                        McpConnection::Failed(reason) => format!(" MCP server '{server}' is not connected: {reason}"),
                        McpConnection::Connecting => {
                            format!(" MCP server '{server}' is still connecting; try again in a moment.")
                        }
                    });
                }
            }
        }
        ToolRejected(msg).into()
    }

    /// Suggest up to 3 available tool names that look similar to `name`.
    /// Uses cheap, dependency-free heuristics: case-insensitive equality,
    /// prefix/substring containment, then bounded edit distance. Helps the
    /// model recover from hallucinated tool names (#104).
    pub(super) fn closest_tool_names(name: &str, available: &[&str]) -> Vec<String> {
        let needle = name.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(usize, &str)> = available
            .iter()
            .filter_map(|candidate| {
                let hay = candidate.to_ascii_lowercase();
                let score = if hay == needle {
                    0
                } else if hay.starts_with(&needle) || needle.starts_with(&hay) {
                    1
                } else if hay.contains(&needle) || needle.contains(&hay) {
                    2
                } else {
                    let dist = levenshtein(&needle, &hay);
                    // Only suggest near-misses, scaled to the longer name.
                    let threshold = (hay.len().max(needle.len()) / 3).max(2);
                    if dist <= threshold {
                        3 + dist
                    } else {
                        return None;
                    }
                };
                Some((score, *candidate))
            })
            .collect();
        scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
        scored.into_iter().take(3).map(|(_, name)| name.to_string()).collect()
    }
}

/// Classic Levenshtein edit distance over Unicode scalar values.
/// Used only for tool-name "did you mean" suggestions, so the simple
/// O(n*m) two-row implementation is more than sufficient.
fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr: Vec<usize> = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

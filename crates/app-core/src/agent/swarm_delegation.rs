//! Ordinary delegation uses `task`. Explicit swarm effort has its own directive.

use super::super::Agent;
use crate::config::SwarmDelegationMode;
use crate::message::ToolDefinition;

const GUIDANCE: &str = "# Sub-agents (`task`)
Use `task` for subagents, including parallel work. Reserve `swarm` for an explicit user command or swarm effort mode. Never switch to it automatically.
- Give each assignment a unique `name`, a concrete `task` and the `agent` role that fits it; omit `agent` for `default`. Roles: plan (read-only plan), worker (implements a plan), tiny (small mechanical edit), reviewer (reviews finished work), memory (saves or tidies memory), scout (read-only search), security-reviewer (security audit). Children share the workspace but have separate conversations. Pass shared facts in `context` and keep writes disjoint.";

/// Custom roles listed to the model at most; the rest are named by count.
const MAX_LISTED_ROLES: usize = 16;
/// Longest custom role name listed; a longer one cannot be a `task` role name.
const MAX_ROLE_NAME_CHARS: usize = 64;
/// Characters of a custom role's description that reach the prompt.
const MAX_ROLE_DESCRIPTION_CHARS: usize = 120;

/// The line naming the operator's own subagents, captured at a session boundary.
///
/// Built-in names are already in [`GUIDANCE`]. User definitions are listed, and
/// project definitions only from a trusted workspace, because their text enters
/// the system prompt. Only names `task` accepts are listed (letters, digits,
/// `-`, `_`, at most [`MAX_ROLE_NAME_CHARS`]), and each description is one line
/// without control characters or backticks, cut to [`MAX_ROLE_DESCRIPTION_CHARS`].
pub(in crate::agent) fn custom_roster(working_dir: Option<&std::path::Path>) -> Option<String> {
    let Ok(home) = crate::storage::horon_agent_dir() else {
        return None;
    };
    let project = crate::agent_defs::trusted_project_root(working_dir);
    let custom: Vec<_> = crate::agent_defs::discover_from_roots(project.as_deref(), &home)
        .into_iter()
        .filter(|definition| !crate::agent_defs::store::is_builtin(&definition.name))
        .filter(|definition| callable_name(&definition.name))
        .collect();
    if custom.is_empty() {
        return None;
    }
    let mut entries: Vec<String> = custom
        .iter()
        .take(MAX_LISTED_ROLES)
        .map(|definition| {
            let description = definition
                .description
                .as_deref()
                .map(one_line)
                .filter(|description| !description.is_empty());
            match description {
                Some(description) => format!("{} ({description})", definition.name),
                None => definition.name.clone(),
            }
        })
        .collect();
    if custom.len() > MAX_LISTED_ROLES {
        entries.push(format!("{} more", custom.len() - MAX_LISTED_ROLES));
    }
    Some(format!("\n- Custom roles: {}.", entries.join("; ")))
}

fn callable_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_ROLE_NAME_CHARS
        && name.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_'))
}

fn one_line(text: &str) -> String {
    let stripped = crate::message::strip_ansi_escape_sequences(text);
    let flat: String = stripped
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .filter(|ch| *ch != '`')
        .collect();
    let mut words = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().count() > MAX_ROLE_DESCRIPTION_CHARS {
        words = words.chars().take(MAX_ROLE_DESCRIPTION_CHARS).collect::<String>();
        words.push('…');
    }
    words
}

pub(super) fn section(agent: &Agent, tools: &[ToolDefinition], toolbox: bool) -> Option<String> {
    if agent.session.system_prompt.is_some() || agent.session.parent_id.is_some() {
        return None;
    }
    let cfg = crate::config::config();
    if cfg.agents.swarm_delegation == SwarmDelegationMode::Off {
        return None;
    }

    let provider_effort = agent.provider.reasoning_effort();
    let active_effort = agent
        .cold()
        .and_then(|c| c.turn_effort_override.as_deref())
        .or(provider_effort.as_deref())
        .or(agent.session.reasoning_effort.as_deref());
    if active_effort.is_some_and(crate::prompt::is_swarm_effort) {
        return None;
    }

    let task = tools.iter().find(|tool| tool.name == "task")?;
    if task.defer_loading && !toolbox && !agent.provider.supports_deferred_tools() {
        return None;
    }

    let mut out = GUIDANCE.to_owned();
    if let Some(roster) = agent.subagent_roster.as_deref() {
        out.push_str(roster);
    }
    out.push_str(match cfg.agents.swarm_delegation {
        SwarmDelegationMode::Auto => "\n- Work inline for simple questions and one cohesive change. Delegate independent assignments together or offload broad exploration.",
        SwarmDelegationMode::Eager => "\n- Prefer delegating multi-step work once scope and dependencies are clear.",
        SwarmDelegationMode::Off => return None,
    });
    if cfg.tools.irc
        && tools.iter().any(|t| {
            t.name == crate::config::IRC_TOOL
                && (!t.defer_loading || toolbox || agent.provider.supports_deferred_tools())
        })
    {
        out.push_str("\n- For IRC omit `tools` or include `irc`. Use `handle` or `session_id` from task results or `irc list`. Siblings can talk directly. For live parent replies omit `blocking` in a persistent session with `wait`.");
    }
    if task.defer_loading && toolbox {
        out.push_str(r#" Use `toolbox` with `action: "run"`, `tool: "task"` and the task input in `args`."#);
    }
    Some(out)
}

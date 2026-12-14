//! Ordinary delegation uses `task`. Explicit swarm effort has its own directive.

use super::super::Agent;
use crate::config::SwarmDelegationMode;
use crate::message::ToolDefinition;

const GUIDANCE: &str = "# Sub-agents (`task`)
Use `task` for subagents, including parallel work. Reserve `swarm` for an explicit user command or swarm effort mode. Never switch to it automatically.
- Give each assignment a unique `name`, a concrete `task` and optional `agent` (scout, reviewer, security-reviewer or named role). Children share the workspace but have separate conversations. Pass shared facts in `context` and keep writes disjoint.";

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
        .turn_effort_override
        .as_deref()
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

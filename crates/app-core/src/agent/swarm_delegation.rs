//! Request-level `# Sub-agents (\`swarm\`)` guidance for automatic workload delegation.
//!
//! Kept in the cached `static_part` of [`Agent::build_request_system_prompt`]
//! rather than `build_system_prompt_split`, so a session only receives it when
//! `swarm` is actually reachable in this request's tool catalog (either directly
//! or through `toolbox` / provider-native deferred loading), while keeping the
//! base `core` static prompt byte budget untouched.

use super::super::Agent;
use crate::config::SwarmDelegationMode;
use crate::message::ToolDefinition;

const AUTO_GUIDANCE: &str = "\
# Sub-agents (`swarm`)
Delegate automatically based on workload; you do not need swarm effort enabled first:
- Work inline for single-file edits (~30 lines or under), direct questions, or one cohesive slice after a few `read`/`agentgrep` calls. Never hand one slice to a lone worker.
- Fan out with `swarm` (`action: \"spawn_many\"`, shared `context`, and per-task `label` + `prompt`) when 2+ independent slices each need several tool calls; pass `isolation: \"worktree\"` when parallel workers edit files in the same repository.
- Built-in roles for `agent`: `\"scout\"` (read-only codebase mapping while you keep working), `\"reviewer\"` (independent bug/regression check), and `\"security-reviewer\"` (read-only trust-boundary and injection audit), overridden by `.horon/agents/` or `~/.horon/agents/`.
- Children do not see your conversation: put exact paths, contracts, and acceptance checks in `context`/`prompt`. Finished children wake this session and publish their output at `read` `file_path: \"agent://<session_id>\"`.";

const EAGER_GUIDANCE: &str = "\
# Sub-agents (`swarm`)
Prefer delegating multi-step work once scope and cross-slice contracts are clear:
- Keep only trivial single-file edits (~30 lines or under), direct questions, or one indivisible slice inline.
- Delegate features, multi-file changes, refactors, test additions, and unfamiliar codebase mapping via `swarm` (`action: \"spawn_many\"` for 2+ independent tasks with shared `context`, or `action: \"spawn\"` for a focused `\"scout\"`, `\"reviewer\"`, or `\"security-reviewer\"` pass; pass `isolation: \"worktree\"` for parallel file edits).
- Built-in roles for `agent`: `\"scout\"` (read-only codebase mapping), `\"reviewer\"` (independent bug/regression check), and `\"security-reviewer\"` (read-only trust-boundary and injection audit), overridden by `.horon/agents/` or `~/.horon/agents/`.
- Children do not see your conversation: put exact paths, contracts, and acceptance checks in `context`/`prompt`. Finished children wake this session and publish their output at `read` `file_path: \"agent://<session_id>\"`.";

const DEFERRED_TOOLBOX_SUFFIX: &str = " If `swarm` is not in the direct tool list, call `toolbox` directly with `action: \"run\"`, `tool: \"swarm\"`, and `args` holding the `swarm` parameters (for example `{\"action\":\"spawn_many\",\"context\":\"...\",\"tasks\":[{\"label\":\"...\",\"agent\":\"scout\",\"prompt\":\"...\"}]}`).";

/// Render `# Sub-agents (\`swarm\`)` when `agent` is a top-level coordinator
/// outside explicit `/effort swarm*` mode and `swarm` is reachable in `tools`.
pub(super) fn section(agent: &Agent, tools: &[ToolDefinition], toolbox: bool) -> Option<String> {
    if agent.session.system_prompt.is_some() || agent.session.parent_id.is_some() {
        return None;
    }
    let cfg = crate::config::config();
    if !cfg.features.swarm || cfg.agents.swarm_delegation == SwarmDelegationMode::Off {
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

    let swarm = tools.iter().find(|tool| tool.name == "swarm")?;
    if swarm.defer_loading && !toolbox && !agent.provider.supports_deferred_tools() {
        return None;
    }

    let mut out = match cfg.agents.swarm_delegation {
        SwarmDelegationMode::Auto => AUTO_GUIDANCE.to_string(),
        SwarmDelegationMode::Eager => EAGER_GUIDANCE.to_string(),
        SwarmDelegationMode::Off => return None,
    };
    if swarm.defer_loading && toolbox {
        out.push_str(DEFERRED_TOOLBOX_SUFFIX);
    }
    Some(out)
}

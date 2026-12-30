//! Read-only consult children.
//!
//! A consult answers from a copied transcript, so its stored session narrows
//! every agent built for it to [`crate::session_scope::CONSULT_TOOLS`] and
//! keeps the registered policy closed to client overlays. Both rules live
//! together here because they are one behavior: the child cannot widen after
//! the fork. A child of a named role keeps its tools the same way.

use super::Agent;
use super::memory_runtime::MemoryToolPolicyBaseline;
use super::shared_tools;
use crate::config::{IRC_TOOL, LoadMode, ToolLoadTiers};
use crate::session::Session;
use std::collections::HashSet;
use std::sync::Arc;

impl Agent {
    /// Mark this session as a read-only consult child.
    ///
    /// The flag is persisted with the session, so every later agent built for
    /// it starts on the consult tool list instead of the configured profile.
    pub(crate) fn mark_consult(&mut self) {
        self.session.consult = true;
    }

    /// Put `session` in the place of this agent's session, with its limits.
    ///
    /// An agent keeps the tools it was built with when it changes sessions,
    /// unless either of the two is a consult or a named role.
    pub(super) fn replace_session(&mut self, mut session: Session) {
        super::memory_runtime::keep_allowed_choice(&mut session);
        super::tool_result_trim::adopt(&mut session);
        crate::tool::bash::shell_dir::adopt(&mut session);
        self.memory_enabled = super::memory_runtime::resolved_memory_enabled(&session, crate::config::config());
        let limited = is_limited(&self.session) || is_limited(&session);
        self._secret_vault_registration = crate::secrets::register_session_vault(&session.id);
        self.advisor = None;
        self.advisor_cursor = 0;
        self.advisor_blocker_turn = None;
        self.advisor_enabled = None;
        self.install_restored_session(session);
        if !limited {
            return;
        }
        let tools = &crate::config::config().tools;
        let selection = tools.selection();
        let surface = tool_surface(
            &self.session,
            selection.allowed_tools,
            selection.disabled_tools,
            Self::default_core_profile(tools),
        );
        let allowed_tools = shared_tools::share_optional_string_set(surface.allowed_tools);
        let disabled_tools = shared_tools::share_string_set(surface.disabled_tools);
        let load_tiers = shared_tools::share_load_tiers(surface.load_tiers);
        self.memory_tool_policy = shared_tools::share_memory_tool_policy(MemoryToolPolicyBaseline::new(
            &allowed_tools,
            &disabled_tools,
            surface.default_core_profile,
        ));
        self.allowed_tools = allowed_tools;
        self.disabled_tools = disabled_tools;
        self.load_tiers = load_tiers;
    }
}

/// The allow-list a session may use, with a consult child forced read-only.
///
/// The dispatcher rule is applied after the consult narrowing, so a consult
/// child never lists an eager tool the profile would have offered it.
pub(crate) fn narrow(
    tools: &crate::config::ToolConfig,
    session: &Session,
    allowed_tools: Option<HashSet<String>>,
    core_listed: bool,
) -> Option<HashSet<String>> {
    let allowed_tools = if session.consult {
        let consult: HashSet<String> = crate::session_scope::CONSULT_TOOLS
            .iter()
            .filter(|tool| {
                allowed_tools
                    .as_ref()
                    .is_none_or(|base| crate::tool::tool_names::tool_name_is_allowed(base, tool))
            })
            .map(|tool| (*tool).to_string())
            .collect();
        Some(consult)
    } else {
        allowed_tools
    };
    Agent::without_unreachable_dispatcher(tools, allowed_tools, core_listed)
}

/// The tools of a child of a named role, as its definition leaves them.
fn apply_role(
    session: &Session,
    allowed_tools: Option<HashSet<String>>,
    mut disabled_tools: HashSet<String>,
    default_core_profile: bool,
) -> (Option<HashSet<String>>, HashSet<String>, bool) {
    let Some(role) = &session.role_tools else {
        return (allowed_tools, disabled_tools, default_core_profile);
    };
    disabled_tools.extend(role.without.iter().cloned());
    match (&allowed_tools, &role.allowed) {
        (Some(base), Some(allowed)) => {
            let narrowed: HashSet<String> = allowed
                .iter()
                .filter(|tool| crate::tool::tool_names::tool_name_is_allowed(base, tool))
                .cloned()
                .collect();
            (Some(narrowed), disabled_tools, false)
        }
        (None, Some(allowed)) => (Some(allowed.iter().cloned().collect()), disabled_tools, false),
        (_, None) => (allowed_tools, disabled_tools, default_core_profile),
    }
}

/// What a session may call and how each tool is offered.
pub(crate) struct ToolSurface {
    pub(crate) allowed_tools: Option<HashSet<String>>,
    pub(crate) disabled_tools: HashSet<String>,
    pub(crate) load_tiers: ToolLoadTiers,
    pub(crate) default_core_profile: bool,
}

/// `default_core_profile` is already "the untouched default `core` profile and
/// no explicit allow-list": `new_with_session` clears it for a caller-supplied
/// list. Listing the core tools additionally needs the dispatcher that reaches
/// them, so an operator who removed `toolbox` gets every core tool eager again
/// instead of tools nothing can call.
pub(crate) fn tool_surface(
    session: &Session,
    allowed_tools: Option<HashSet<String>>,
    disabled_tools: HashSet<String>,
    default_core_profile: bool,
) -> ToolSurface {
    let tool_config = &crate::config::config().tools;
    let (allowed_tools, disabled_tools, default_core_profile) =
        apply_role(session, allowed_tools, disabled_tools, default_core_profile);
    let core_listed = default_core_profile && tool_config.toolbox_reachable();
    let allowed_tools = narrow(tool_config, session, allowed_tools, core_listed);
    let mut load_tiers = tool_config.load_tiers(allowed_tools.as_ref(), core_listed);
    // An isolated task has no toolbox to dispatch a discoverable IRC tool.
    // Keep the granted direct call usable even with a discoverable override.
    if session.parent_id.is_some()
        && allowed_tools
            .as_ref()
            .is_some_and(|tools| tools.contains(IRC_TOOL) && !tools.contains(crate::config::TOOLBOX_TOOL))
        && load_tiers.tier(IRC_TOOL) == LoadMode::Discoverable
    {
        load_tiers.force_essential(IRC_TOOL);
    }
    // `eval` earns an eager slot only where a cell can start: its schema is
    // worth the cached-prefix bytes when a Python interpreter is on PATH and
    // is dead weight when none is. An explicit `[tools.load_mode] eval`
    // entry still wins, and a switch that turns the tool off removes it
    // before the tier matters.
    if core_listed
        && tool_config.eval
        && load_tiers.explicit_tier(crate::tool::eval::NAME).is_none()
        && crate::tool::eval::interpreter_on_path()
    {
        load_tiers.force_essential(crate::tool::eval::NAME);
    }
    ToolSurface {
        allowed_tools,
        disabled_tools,
        load_tiers,
        default_core_profile,
    }
}

fn is_limited(session: &Session) -> bool {
    session.consult || session.role_tools.is_some()
}

/// Register the session's tool policy and keep a consult child's closed.
///
/// The policy is registered first and marked second, because the allow list
/// that build registered is the one no client overlay may replace.
pub(crate) fn register(
    session: &Session,
    allowed_tools: &Option<Arc<HashSet<String>>>,
    disabled_tools: &Arc<HashSet<String>>,
) -> crate::tool::SessionToolPolicyRegistration {
    let registration = crate::tool::register_session_tool_policy_shared(
        &session.id,
        allowed_tools.as_ref().map(Arc::clone),
        Arc::clone(disabled_tools),
    );
    if is_limited(session) {
        crate::tool::mark_session_consult_policy(&session.id);
    }
    if session.is_memory_only() {
        crate::tool::register_session_memory_only(&session.id, true);
    } else {
        crate::plan_mode::restore(&session.id);
    }
    registration
}

pub(crate) fn register_runtime_options(session: &Session, tiers: &Arc<crate::config::ToolLoadTiers>) {
    crate::tool::register_session_runtime_options_shared(
        &session.id,
        Arc::clone(tiers),
        session.is_memory_only(),
        &session.additional_dirs(),
    );
}

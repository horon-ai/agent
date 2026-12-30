//! One-shot launch overrides for `horon acp`, bridged from `tern acp horon`
//! via `HORON_AGENT_ACP_LAUNCH_JSON` and direct CLI flags (such as
//! `--model-preset`).

use super::*;
use crate::cli::launch_overrides::{ROLE_PROFILE_ENV, profile_model_spec, session_model_spec};
use crate::cli::provider_init::parse_provider_choice;
use crate::config::{LanguageSetting, Managed, McpToolsMode, ModelRole, PrewalkConfig, TimezoneSetting};

#[path = "../../../packages/tern-plugin/launch_args.rs"]
#[allow(dead_code)]
mod launch_args;

pub(super) use launch_args::AcpLaunchPayload;

const SUPPORTED_ROLES: [ModelRole; 5] = [
    ModelRole::Default,
    ModelRole::Plan,
    ModelRole::Aux,
    ModelRole::Judge,
    ModelRole::Image,
];

/// A non-fatal startup notice emitted to clients advertising `session.notices`
/// and logged to the daemon/adapter log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StartupNotice {
    pub(super) severity: &'static str,
    pub(super) message: String,
}

impl StartupNotice {
    pub(super) fn warning(message: impl Into<String>) -> Self {
        Self {
            severity: "warning",
            message: message.into(),
        }
    }

    pub(super) fn info(message: impl Into<String>) -> Self {
        Self {
            severity: "info",
            message: message.into(),
        }
    }
}

/// One-shot session launch plan stored on [`AcpRuntime`] and consumed by the
/// first `session/new`, `session/load`, or `session/resume` on the connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SessionLaunchPlan {
    pub(super) provider_choice: Option<ProviderChoice>,
    pub(super) provider_profile: Option<String>,
    pub(super) model_preset: Option<String>,
    pub(super) model: Option<String>,
    pub(super) plan: bool,
    pub(super) goal: Option<(String, u64)>,
    pub(super) language: Option<String>,
    pub(super) timezone: Option<String>,
    pub(super) notices: Vec<StartupNotice>,
}

impl SessionLaunchPlan {
    pub(super) fn is_empty(&self) -> bool {
        self.provider_choice.is_none()
            && self.provider_profile.is_none()
            && self.model_preset.is_none()
            && self.model.is_none()
            && !self.plan
            && self.goal.is_none()
            && self.language.is_none()
            && self.timezone.is_none()
            && self.notices.is_empty()
    }
}

/// Validated launch overrides resolved at `horon acp` startup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct AcpLaunchOverrides {
    pub(super) provider_choice: Option<ProviderChoice>,
    pub(super) provider_profile: Option<String>,
    pub(super) model_preset: Option<String>,
    pub(super) model: Option<String>,
    pub(super) plan: bool,
    pub(super) goal: Option<(String, u64)>,
    pub(super) language: Option<String>,
    pub(super) timezone: Option<String>,
    pub(super) tool_profile: Option<String>,
    pub(super) notices: Vec<StartupNotice>,
    tools: Option<String>,
    disabled_tools: Option<String>,
    disable_base_tools: bool,
    mcp_tools: Option<String>,
    mcp_tools_token_threshold: Option<usize>,
    trust_workspace: bool,
    roles: Vec<(ModelRole, String)>,
    role_profile: Option<String>,
    prewalk: Option<String>,
    no_prewalk: bool,
    no_context_files: bool,
    no_rules: bool,
    rules: Vec<String>,
    no_skills: bool,
    skills: Vec<String>,
}

impl AcpLaunchOverrides {
    /// Read and immediately remove `HORON_AGENT_ACP_LAUNCH_JSON` from process
    /// env so neither a spawned daemon nor tool children inherit it, validate
    /// all fields against [`Managed::current`], and apply cold-daemon env vars
    /// when no daemon is already running.
    pub(super) fn take_from_env_and_cli(
        cli_model_preset: Option<String>,
        cli_provider: &ProviderChoice,
        cli_provider_profile: Option<&str>,
        daemon_already_running: bool,
    ) -> Self {
        let (payload, parse_notice) = take_payload_from_env();
        let managed = Managed::current();
        let mut overrides = Self::from_payload_and_managed(
            payload,
            cli_model_preset,
            cli_provider,
            cli_provider_profile,
            &managed,
            daemon_already_running,
        );
        if let Some(notice) = parse_notice {
            overrides.notices.insert(0, notice);
        }
        overrides.apply_process_env(daemon_already_running);
        overrides
    }

    /// Pure validation and override resolution against an explicit [`Managed`]
    /// policy, suitable for unit testing without mutating global env.
    pub(super) fn from_payload_and_managed(
        payload: AcpLaunchPayload,
        cli_model_preset: Option<String>,
        cli_provider: &ProviderChoice,
        cli_provider_profile: Option<&str>,
        managed: &Managed<'_>,
        daemon_already_running: bool,
    ) -> Self {
        let config = managed.config;
        let mut notices = Vec::new();

        let provider_choice = validate_provider(payload.provider.as_deref(), managed, &mut notices);
        let provider_profile = validate_provider_profile(payload.provider_profile.as_deref(), managed, &mut notices);

        let effective_profile = nonempty_str(cli_provider_profile)
            .or_else(|| provider_profile.clone())
            .or_else(|| provider_choice_profile_name(cli_provider))
            .or_else(|| provider_choice.as_ref().and_then(provider_choice_profile_name))
            .or_else(|| nonempty_str(config.provider.default_provider.as_deref()));

        let mut model = validate_model(
            payload.model.as_deref(),
            effective_profile.as_deref(),
            managed,
            &mut notices,
        );
        let model_preset =
            nonempty_str(cli_model_preset.as_deref()).or_else(|| nonempty_str(payload.model_preset.as_deref()));

        let roles = validate_roles(
            &payload.roles,
            effective_profile.as_deref(),
            managed,
            &mut model,
            &mut notices,
        );
        let (prewalk, no_prewalk) =
            validate_prewalk(payload.prewalk.as_deref(), payload.no_prewalk, managed, &mut notices);

        let tool_profile = validate_tool_profile(payload.tool_profile.as_deref(), managed, &mut notices);
        let tools = validate_tool_list(
            "--tools",
            "tools.enabled",
            payload.tools.as_deref(),
            &config.tools.enabled,
            managed,
            &mut notices,
        );
        let disabled_tools = validate_tool_list(
            "--disabled-tools",
            "tools.disabled",
            payload.disabled_tools.as_deref(),
            &config.tools.disabled,
            managed,
            &mut notices,
        );
        let disable_base_tools = validate_disable_base_tools(payload.disable_base_tools, managed, &mut notices);
        let mcp_tools = validate_mcp_tools(payload.mcp_tools.as_deref(), managed, &mut notices);
        let mcp_tools_token_threshold =
            validate_mcp_threshold(payload.mcp_tools_token_threshold, managed, &mut notices);

        let language = validate_language(payload.language.as_deref(), managed, &mut notices);
        let timezone = validate_timezone(payload.timezone.as_deref(), managed, &mut notices);
        let goal = validate_goal(payload.goal.as_deref(), payload.goal_budget, &mut notices);

        let rules = validate_patterns("--rules", &payload.rules, crate::rules::parse_patterns, &mut notices);
        let skills = validate_patterns("--skills", &payload.skills, crate::skill::parse_patterns, &mut notices);

        if !payload.unforwarded.is_empty() {
            notices.push(StartupNotice::warning(format!(
                "Some launch options could not be applied in Tern ACP chat: {} \
                 (use 'tern plain horon' or 'HORON_NO_TERN=1 horon' for horon-tui)",
                payload.unforwarded.join(", ")
            )));
        }

        let mut overrides = Self {
            provider_choice,
            provider_profile,
            model_preset,
            model,
            plan: payload.plan,
            goal,
            language,
            timezone,
            tool_profile,
            notices,
            tools,
            disabled_tools,
            disable_base_tools,
            mcp_tools,
            mcp_tools_token_threshold,
            trust_workspace: payload.trust_workspace,
            roles,
            role_profile: effective_profile,
            prewalk,
            no_prewalk,
            no_context_files: payload.no_context_files,
            no_rules: payload.no_rules,
            rules,
            no_skills: payload.no_skills,
            skills,
        };

        if daemon_already_running {
            let daemon_only = overrides.active_daemon_only_flags();
            if !daemon_only.is_empty() {
                overrides.notices.push(StartupNotice::warning(format!(
                    "Horon daemon is already running; these options only apply when starting a new daemon: {}",
                    daemon_only.join(", ")
                )));
            }
        }

        overrides
    }

    /// Apply process-level and cold-daemon environment variables.
    ///
    /// Never sets `HORON_AGENT_MODEL_PRESET` in process env so a shared daemon
    /// does not apply this invocation's preset to unrelated future sessions.
    pub(super) fn apply_process_env(&mut self, daemon_already_running: bool) {
        let mut invalidate = false;

        if let Some(tool_profile) = self.tool_profile.as_deref() {
            crate::env::set_var("HORON_AGENT_TOOL_PROFILE", tool_profile);
            invalidate = true;
        }

        if !daemon_already_running {
            if let Some(tools) = self.tools.as_deref() {
                crate::env::set_var("HORON_AGENT_TOOLS", tools);
                invalidate = true;
            }
            if let Some(disabled_tools) = self.disabled_tools.as_deref() {
                crate::env::set_var("HORON_AGENT_DISABLED_TOOLS", disabled_tools);
                invalidate = true;
            }
            if self.disable_base_tools {
                crate::env::set_var("HORON_AGENT_DISABLE_BASE_TOOLS", "1");
                invalidate = true;
            }
            if let Some(mcp_tools) = self.mcp_tools.as_deref() {
                crate::env::set_var("HORON_AGENT_MCP_TOOLS", mcp_tools);
                invalidate = true;
            }
            if let Some(threshold) = self.mcp_tools_token_threshold {
                crate::env::set_var("HORON_AGENT_MCP_TOOLS_TOKEN_THRESHOLD", threshold.to_string());
                invalidate = true;
            }
            if let Some(language) = self.language.as_deref() {
                crate::env::set_var("HORON_AGENT_LANGUAGE", language);
                invalidate = true;
            }
            if let Some(timezone) = self.timezone.as_deref() {
                crate::env::set_var("HORON_AGENT_TIMEZONE", timezone);
                invalidate = true;
            }
            if self.no_context_files {
                crate::env::set_var(crate::prompt::NO_CONTEXT_FILES_ENV, "1");
            }
            if self.no_rules {
                crate::env::set_var(crate::prompt::NO_RULES_ENV, "1");
            } else if !self.rules.is_empty() {
                crate::env::set_var(crate::rules::RULES_ALLOW_ENV, self.rules.join(","));
            }
            if self.no_skills {
                crate::env::set_var(crate::skill::NO_SKILLS_ENV, "1");
            } else if !self.skills.is_empty() {
                crate::env::set_var(crate::skill::SKILLS_ALLOW_ENV, self.skills.join(","));
            }
            if self.no_prewalk {
                crate::env::set_var(PrewalkConfig::ENABLED_ENV, "0");
                invalidate = true;
            } else if let Some(into) = self.prewalk.as_deref() {
                crate::env::set_var(PrewalkConfig::ENABLED_ENV, "1");
                crate::env::set_var(PrewalkConfig::INTO_ENV, into);
                invalidate = true;
            }
            if !self.roles.is_empty() {
                for (role, model) in &self.roles {
                    crate::env::set_var(role.launch_env_key(), model);
                }
                if let Some(profile) = self.role_profile.as_deref() {
                    crate::env::set_var(ROLE_PROFILE_ENV, profile);
                }
                invalidate = true;
            }
            if self.trust_workspace {
                crate::workspace_trust::set_cli_trust_workspace(true);
                crate::env::set_var(crate::workspace_trust::TRUST_ENV, "trust");
            }
        }

        if invalidate {
            crate::config::invalidate_config_cache();
        }
    }

    /// Convert into a one-shot session plan, returning `None` when empty.
    pub(super) fn into_session_plan(self) -> Option<SessionLaunchPlan> {
        let plan = SessionLaunchPlan {
            provider_choice: self.provider_choice,
            provider_profile: self.provider_profile,
            model_preset: self.model_preset,
            model: self.model,
            plan: self.plan,
            goal: self.goal,
            language: self.language,
            timezone: self.timezone,
            notices: self.notices,
        };
        if plan.is_empty() { None } else { Some(plan) }
    }

    fn active_daemon_only_flags(&self) -> Vec<&'static str> {
        let candidates = [
            (self.tool_profile.is_some(), "--tool-profile"),
            (self.tools.is_some(), "--tools"),
            (self.disabled_tools.is_some(), "--disabled-tools"),
            (self.disable_base_tools, "--disable-base-tools"),
            (self.mcp_tools.is_some(), "--mcp-tools"),
            (self.mcp_tools_token_threshold.is_some(), "--mcp-tools-token-threshold"),
            (self.roles.iter().any(|(role, _)| *role != ModelRole::Default), "--role"),
            (self.prewalk.is_some(), "--prewalk"),
            (self.no_prewalk, "--no-prewalk"),
            (self.no_context_files, "--no-context-files"),
            (self.no_rules, "--no-rules"),
            (!self.rules.is_empty(), "--rules"),
            (self.no_skills, "--no-skills"),
            (!self.skills.is_empty(), "--skills"),
            (self.trust_workspace, "--trust-workspace"),
        ];
        candidates
            .into_iter()
            .filter_map(|(active, flag)| active.then_some(flag))
            .collect()
    }
}

fn take_payload_from_env() -> (AcpLaunchPayload, Option<StartupNotice>) {
    match std::env::var(launch_args::ACP_LAUNCH_ENV) {
        Ok(raw) => {
            crate::env::remove_var(launch_args::ACP_LAUNCH_ENV);
            if raw.trim().is_empty() {
                (AcpLaunchPayload::default(), None)
            } else {
                match AcpLaunchPayload::from_json_str(&raw) {
                    Ok(payload) => (payload, None),
                    Err(err) => (
                        AcpLaunchPayload::default(),
                        Some(StartupNotice::warning(format!(
                            "Ignored malformed {}: {err}",
                            launch_args::ACP_LAUNCH_ENV
                        ))),
                    ),
                }
            }
        }
        Err(std::env::VarError::NotPresent) => (AcpLaunchPayload::default(), None),
        Err(std::env::VarError::NotUnicode(_)) => {
            crate::env::remove_var(launch_args::ACP_LAUNCH_ENV);
            (
                AcpLaunchPayload::default(),
                Some(StartupNotice::warning(format!(
                    "Ignored malformed {}: value is not valid UTF-8",
                    launch_args::ACP_LAUNCH_ENV
                ))),
            )
        }
    }
}

fn nonempty_str(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn provider_choice_profile_name(choice: &ProviderChoice) -> Option<String> {
    match choice {
        ProviderChoice::Auto => None,
        ProviderChoice::OpenaiCompatible => Some("openai-compatible".to_owned()),
        ProviderChoice::Profile(name) => nonempty_str(Some(name)),
    }
}

fn validate_provider(
    raw: Option<&str>,
    managed: &Managed<'_>,
    notices: &mut Vec<StartupNotice>,
) -> Option<ProviderChoice> {
    let raw = nonempty_str(raw)?;
    let choice = match parse_provider_choice(&raw) {
        Ok(choice) => choice,
        Err(err) => {
            notices.push(StartupNotice::warning(format!(
                "Ignored invalid --provider '{raw}': {err}"
            )));
            return None;
        }
    };
    if let Some(name) = choice.profile_id()
        && let Err(err) = managed.provider(name)
    {
        notices.push(StartupNotice::warning(format!("Ignored --provider '{raw}': {err:#}")));
        return None;
    }
    match choice {
        ProviderChoice::Auto => None,
        other => Some(other),
    }
}

fn validate_provider_profile(
    raw: Option<&str>,
    managed: &Managed<'_>,
    notices: &mut Vec<StartupNotice>,
) -> Option<String> {
    let name = nonempty_str(raw)?;
    if let Err(err) = managed.provider(&name) {
        notices.push(StartupNotice::warning(format!(
            "Ignored --provider-profile '{name}': {err:#}"
        )));
        return None;
    }
    Some(name)
}

fn validate_model(
    raw: Option<&str>,
    effective_profile: Option<&str>,
    managed: &Managed<'_>,
    notices: &mut Vec<StartupNotice>,
) -> Option<String> {
    let model = nonempty_str(raw)?;
    if let Err(err) = managed.model(&model, effective_profile) {
        notices.push(StartupNotice::warning(format!("Ignored --model '{model}': {err:#}")));
        return None;
    }
    Some(model)
}

fn validate_roles(
    raw_roles: &[String],
    effective_profile: Option<&str>,
    managed: &Managed<'_>,
    explicit_model: &mut Option<String>,
    notices: &mut Vec<StartupNotice>,
) -> Vec<(ModelRole, String)> {
    let mut parsed: Vec<(ModelRole, String)> = Vec::new();
    for entry in raw_roles {
        let Some((name, model)) = entry.split_once('=') else {
            notices.push(StartupNotice::warning(format!(
                "Ignored invalid --role '{entry}': expected NAME=MODEL"
            )));
            continue;
        };
        let role_name = name.trim();
        let Some(role) = SUPPORTED_ROLES.into_iter().find(|r| r.as_str() == role_name) else {
            notices.push(StartupNotice::warning(format!(
                "Ignored invalid --role '{entry}': unknown role '{role_name}' (supported: default, plan, aux, judge, image)"
            )));
            continue;
        };
        let role_model = model.trim();
        if role_model.is_empty() {
            notices.push(StartupNotice::warning(format!(
                "Ignored invalid --role '{entry}': missing model id after '='"
            )));
            continue;
        }
        let check = match (role, effective_profile) {
            (ModelRole::Default, _) => managed.model(role_model, effective_profile),
            (_, Some(profile)) => managed.role(role, role_model, profile),
            (_, None) => Ok(()),
        };
        if let Err(err) = check {
            notices.push(StartupNotice::warning(format!(
                "Ignored --role {role_name}={role_model}: {err:#}"
            )));
            continue;
        }
        match parsed.iter_mut().find(|(existing, _)| *existing == role) {
            Some((_, current)) => *current = role_model.to_owned(),
            None => parsed.push((role, role_model.to_owned())),
        }
    }

    if let Some((_, default_model)) = parsed.iter().find(|(role, _)| *role == ModelRole::Default) {
        match explicit_model.as_deref() {
            Some(existing) if existing != default_model => {
                notices.push(StartupNotice::warning(format!(
                    "Ignored --role default={default_model}: conflicts with --model {existing}"
                )));
            }
            None => {
                *explicit_model = Some(default_model.clone());
            }
            Some(_) => {}
        }
    }

    parsed
}

fn validate_prewalk(
    prewalk: Option<&str>,
    no_prewalk: bool,
    managed: &Managed<'_>,
    notices: &mut Vec<StartupNotice>,
) -> (Option<String>, bool) {
    let config = managed.config;
    if no_prewalk {
        if let Err(err) = managed.keep("prewalk.enabled", config.prewalk.enabled) {
            notices.push(StartupNotice::warning(format!("Ignored --no-prewalk: {err:#}")));
            return (None, false);
        }
        return (None, true);
    }
    let Some(into) = nonempty_str(prewalk) else {
        return (None, false);
    };
    let check = managed
        .keep("prewalk.enabled", !config.prewalk.enabled)
        .and_then(|()| managed.keep("prewalk.into", config.prewalk.into.as_deref() != Some(into.as_str())));
    if let Err(err) = check {
        notices.push(StartupNotice::warning(format!("Ignored --prewalk '{into}': {err:#}")));
        return (None, false);
    }
    (Some(into), false)
}

fn validate_tool_profile(raw: Option<&str>, managed: &Managed<'_>, notices: &mut Vec<StartupNotice>) -> Option<String> {
    let profile = nonempty_str(raw)?;
    if let Err(err) = managed.keep("tools.profile", profile != managed.config.tools.profile) {
        notices.push(StartupNotice::warning(format!(
            "Ignored --tool-profile '{profile}': {err:#}"
        )));
        return None;
    }
    Some(profile)
}

fn validate_tool_list(
    flag: &str,
    key: &str,
    raw: Option<&str>,
    configured: &[String],
    managed: &Managed<'_>,
    notices: &mut Vec<StartupNotice>,
) -> Option<String> {
    let value = nonempty_str(raw)?;
    let named: Vec<String> = value.split(',').map(|item| item.trim().to_owned()).collect();
    if let Err(err) = managed.keep(key, named != configured) {
        notices.push(StartupNotice::warning(format!("Ignored {flag}: {err:#}")));
        return None;
    }
    Some(value)
}

fn validate_disable_base_tools(disable: bool, managed: &Managed<'_>, notices: &mut Vec<StartupNotice>) -> bool {
    if !disable {
        return false;
    }
    if let Err(err) = managed.keep("tools.disable_base_tools", !managed.config.tools.disable_base_tools) {
        notices.push(StartupNotice::warning(format!("Ignored --disable-base-tools: {err:#}")));
        return false;
    }
    true
}

fn validate_mcp_tools(raw: Option<&str>, managed: &Managed<'_>, notices: &mut Vec<StartupNotice>) -> Option<String> {
    let value = nonempty_str(raw)?;
    let Some(mode) = McpToolsMode::parse(&value) else {
        notices.push(StartupNotice::warning(format!("Ignored invalid --mcp-tools '{value}'")));
        return None;
    };
    if let Err(err) = managed.keep("tools.mcp_tools", mode != managed.config.tools.mcp_tools) {
        notices.push(StartupNotice::warning(format!(
            "Ignored --mcp-tools '{value}': {err:#}"
        )));
        return None;
    }
    Some(value)
}

fn validate_mcp_threshold(
    threshold: Option<usize>,
    managed: &Managed<'_>,
    notices: &mut Vec<StartupNotice>,
) -> Option<usize> {
    let threshold = threshold?;
    if let Err(err) = managed.keep(
        "tools.mcp_tools_token_threshold",
        threshold != managed.config.tools.mcp_tools_token_threshold,
    ) {
        notices.push(StartupNotice::warning(format!(
            "Ignored --mcp-tools-token-threshold '{threshold}': {err:#}"
        )));
        return None;
    }
    Some(threshold)
}

fn validate_language(raw: Option<&str>, managed: &Managed<'_>, notices: &mut Vec<StartupNotice>) -> Option<String> {
    let raw = nonempty_str(raw)?;
    let setting = match LanguageSetting::parse_strict(&raw) {
        Ok(setting) => setting,
        Err(err) => {
            notices.push(StartupNotice::warning(format!(
                "Ignored invalid --language '{raw}': {err}"
            )));
            return None;
        }
    };
    if let Err(err) = managed.keep("language", setting != managed.config.language_setting()) {
        notices.push(StartupNotice::warning(format!("Ignored --language '{raw}': {err:#}")));
        return None;
    }
    Some(setting.as_str().to_owned())
}

fn validate_timezone(raw: Option<&str>, managed: &Managed<'_>, notices: &mut Vec<StartupNotice>) -> Option<String> {
    let raw = nonempty_str(raw)?;
    let setting = match TimezoneSetting::parse_strict(&raw) {
        Ok(setting) => setting,
        Err(err) => {
            notices.push(StartupNotice::warning(format!(
                "Ignored invalid --timezone '{raw}': {err}"
            )));
            return None;
        }
    };
    if let Err(err) = managed.keep("timezone", setting != managed.config.timezone_setting()) {
        notices.push(StartupNotice::warning(format!("Ignored --timezone '{raw}': {err:#}")));
        return None;
    }
    Some(setting.as_str().to_owned())
}

fn validate_goal(
    raw_goal: Option<&str>,
    budget: Option<u64>,
    notices: &mut Vec<StartupNotice>,
) -> Option<(String, u64)> {
    match (nonempty_str(raw_goal), budget) {
        (Some(title), Some(budget)) if budget > 0 => Some((title, budget)),
        (Some(_), Some(_)) => {
            notices.push(StartupNotice::warning(
                "Ignored --goal: --goal-budget must be greater than zero",
            ));
            None
        }
        (Some(_), None) => {
            notices.push(StartupNotice::warning("Ignored --goal: requires --goal-budget"));
            None
        }
        (None, Some(_)) => {
            notices.push(StartupNotice::warning("Ignored --goal-budget: requires --goal"));
            None
        }
        (None, None) => None,
    }
}

fn validate_patterns(
    flag: &str,
    raw_values: &[String],
    parse: fn(&str) -> Result<Vec<String>>,
    notices: &mut Vec<StartupNotice>,
) -> Vec<String> {
    let mut out = Vec::new();
    for raw in raw_values {
        match parse(raw) {
            Ok(parsed) => out.extend(parsed),
            Err(err) => notices.push(StartupNotice::warning(format!(
                "Ignored invalid {flag} '{raw}': {err:#}"
            ))),
        }
    }
    out
}

async fn run_startup_runtime_command(session: &DaemonSession, command: &str, args: Vec<String>) -> Result<String> {
    let id = session.next_id();
    let request = Request::RuntimeCommand {
        id,
        command: command.to_owned(),
        args,
    };
    let mut reply = session.request(id, &request).await?;
    let wait = async {
        loop {
            match reply.next().await? {
                ServerEvent::Ack { .. } => {}
                ServerEvent::RuntimeCommandResult {
                    id: reply_id, message, ..
                } if reply_id == id => return Ok(message),
                ServerEvent::Error {
                    id: reply_id, message, ..
                } if reply_id == id => anyhow::bail!(message),
                _ => {}
            }
        }
    };
    match tokio::time::timeout(DAEMON_CONFIG_REPLY_BOUND, wait).await {
        Ok(result) => result,
        Err(_) => anyhow::bail!(
            "timed out after {}s waiting for '{command}' reply",
            DAEMON_CONFIG_REPLY_BOUND.as_secs()
        ),
    }
}

async fn apply_language_and_timezone(
    session: &DaemonSession,
    language: Option<String>,
    timezone: Option<String>,
    notices: &mut Vec<StartupNotice>,
) {
    if let Some(lang) = language
        && let Err(err) = run_startup_runtime_command(session, "language", vec!["session".to_owned(), lang]).await
    {
        notices.push(StartupNotice::warning(format!("Could not apply --language: {err:#}")));
    }
    if let Some(tz) = timezone
        && let Err(err) = run_startup_runtime_command(session, "timezone", vec!["session".to_owned(), tz]).await
    {
        notices.push(StartupNotice::warning(format!("Could not apply --timezone: {err:#}")));
    }
}

fn requested_profile_name<'a>(
    provider_choice: &'a ProviderChoice,
    provider_profile: Option<&'a str>,
) -> Option<&'a str> {
    provider_profile
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| match provider_choice {
            ProviderChoice::Profile(name) => Some(name.trim()).filter(|name| !name.is_empty()),
            ProviderChoice::Auto | ProviderChoice::OpenaiCompatible => None,
        })
}

impl AcpRuntime {
    /// Consume the one-shot launch plan for the first session created or
    /// loaded on this connection.
    pub(super) async fn take_pending_launch(&self) -> Option<SessionLaunchPlan> {
        self.pending_launch.lock().await.take()
    }

    /// Emit non-fatal startup notices after `session/new`, `session/load`, or
    /// `session/resume` responds. Clients without `session.notices` capability
    /// receive no notice frames.
    pub(super) async fn emit_startup_notices(&self, session_id: &str, notices: Vec<StartupNotice>) -> Result<()> {
        if notices.is_empty() {
            return Ok(());
        }
        let mut updates = Vec::with_capacity(notices.len());
        for notice in notices {
            crate::logging::warn(&format!("ACP startup notice ({}): {}", notice.severity, notice.message));
            updates.push((
                session_id.to_owned(),
                mapper::notice(notice.severity, &notice.message, "Launch notice"),
            ));
        }
        self.write_tern_updates(updates).await
    }

    /// Apply launch overrides for a newly subscribed session, returning the
    /// final `SessionHistory` (refreshed when model/preset changed) and any
    /// startup notices.
    pub(super) async fn apply_new_session_launch(
        &self,
        session: &DaemonSession,
        mut created: Box<SessionHistory>,
        launch_plan: Option<SessionLaunchPlan>,
    ) -> std::result::Result<(Box<SessionHistory>, Vec<StartupNotice>), RpcError> {
        let Some(plan) = launch_plan else {
            match self.select_launch_model(session).await {
                Ok(selected) => {
                    if let Some(selected) = selected {
                        created = selected;
                    }
                    return Ok((created, Vec::new()));
                }
                Err(_) if !model_is_usable(created.provider_model.as_deref(), &created.available_models) => {
                    return Err(RpcError::auth_required());
                }
                Err(err) => {
                    return Err(internal("Failed to select the model horon acp was started with", &err));
                }
            }
        };

        let mut notices = plan.notices;
        let payload_model_or_profile = plan.provider_choice.is_some()
            || nonempty_str(plan.provider_profile.as_deref()).is_some()
            || nonempty_str(plan.model.as_deref()).is_some();
        let effective_profile =
            nonempty_str(self.provider_profile.as_deref()).or_else(|| nonempty_str(plan.provider_profile.as_deref()));
        let effective_choice = if self.provider_choice != ProviderChoice::Auto {
            &self.provider_choice
        } else {
            plan.provider_choice.as_ref().unwrap_or(&self.provider_choice)
        };
        let effective_model = nonempty_str(self.model.as_deref()).or_else(|| nonempty_str(plan.model.as_deref()));

        let mut needs_history_refresh = false;
        if let Some(preset_name) = plan.model_preset {
            // Step 1: Switch provider profile before applying `model_preset` so
            // the preset validates against the requested profile's catalog.
            if let Some(profile) = requested_profile_name(effective_choice, effective_profile.as_deref()) {
                match self
                    .select_launch_provider_profile(session, effective_choice, profile, effective_model.as_deref())
                    .await
                {
                    Ok(true) => needs_history_refresh = true,
                    Ok(false) => {}
                    Err(_) if !model_is_usable(created.provider_model.as_deref(), &created.available_models) => {
                        return Err(RpcError::auth_required());
                    }
                    Err(err) => {
                        notices.push(StartupNotice::warning(format!(
                            "Could not switch to provider profile '{profile}': {err:#}"
                        )));
                    }
                }
            }

            // Step 2: Apply `--model-preset` (with sparse-catalog warm-up and
            // one refresh retry on real daemons).
            if created.available_models.len() <= 1 && self.daemon_connector.is_none() {
                self.warm_model_catalog_for_preset(session).await;
            }
            match self.apply_model_preset_with_retry(session, &preset_name).await {
                Ok(()) => needs_history_refresh = true,
                Err(err) => notices.push(StartupNotice::warning(format!(
                    "Could not apply --model-preset '{preset_name}': {err:#}"
                ))),
            }

            // Step 3: Apply explicit `--model` after `model_preset` so it wins
            // on the main model while keeping preset effort, roles and subagents.
            if let Some(explicit_model) = effective_model {
                match apply_model(session, explicit_model.clone()).await {
                    Ok(()) => needs_history_refresh = true,
                    Err(_)
                        if !needs_history_refresh
                            && !model_is_usable(created.provider_model.as_deref(), &created.available_models) =>
                    {
                        return Err(RpcError::auth_required());
                    }
                    Err(err) => notices.push(StartupNotice::warning(format!(
                        "Could not apply --model '{explicit_model}': {err:#}"
                    ))),
                }
            }
        } else {
            match self
                .select_launch_model_for(
                    session,
                    effective_choice,
                    effective_model.as_deref(),
                    effective_profile.as_deref(),
                )
                .await
            {
                Ok(Some(selected)) => created = selected,
                Ok(None) => {}
                Err(_) if !model_is_usable(created.provider_model.as_deref(), &created.available_models) => {
                    return Err(RpcError::auth_required());
                }
                Err(err) if payload_model_or_profile => {
                    notices.push(StartupNotice::warning(format!(
                        "Could not apply launch provider/model: {err:#}"
                    )));
                }
                Err(err) => {
                    return Err(internal("Failed to select the model horon acp was started with", &err));
                }
            }
        }

        // Step 4: Remaining new-session startup commands.
        if let Some((title, budget)) = plan.goal
            && let Err(err) = run_startup_runtime_command(session, "goal", vec![budget.to_string(), title]).await
        {
            notices.push(StartupNotice::warning(format!("Could not apply --goal: {err:#}")));
        }
        if plan.plan
            && let Err(err) = run_startup_runtime_command(session, "plan", vec!["on".to_owned()]).await
        {
            notices.push(StartupNotice::warning(format!("Could not apply --plan: {err:#}")));
        }
        apply_language_and_timezone(session, plan.language, plan.timezone, &mut notices).await;

        // Step 5: Refresh History once so `session.ui_state` and the
        // `session/new` response carry the preset's model and reasoning effort.
        if needs_history_refresh {
            created = request_history(session)
                .await
                .map_err(|err| internal("Failed to refresh session history after launch overrides", &err))?;
        }

        Ok((created, notices))
    }

    /// Apply explicit one-shot launch overrides to a resumed/loaded session,
    /// refreshing `session.ui_state` when model or preset changed.
    pub(super) async fn apply_resumed_launch(
        &self,
        session: &DaemonSession,
        launch_plan: Option<SessionLaunchPlan>,
    ) -> Vec<StartupNotice> {
        let Some(plan) = launch_plan else {
            return Vec::new();
        };
        let mut notices = plan.notices;
        let mut needs_history_refresh = false;
        let provider_choice = plan.provider_choice.as_ref().unwrap_or(&ProviderChoice::Auto);
        let provider_profile = plan.provider_profile.as_deref();
        let explicit_model = plan.model.as_deref();

        if let Some(preset_name) = plan.model_preset {
            if let Some(profile) = requested_profile_name(provider_choice, provider_profile) {
                match self
                    .select_launch_provider_profile(session, provider_choice, profile, explicit_model)
                    .await
                {
                    Ok(true) => needs_history_refresh = true,
                    Ok(false) => {}
                    Err(err) => notices.push(StartupNotice::warning(format!(
                        "Could not switch to provider profile '{profile}': {err:#}"
                    ))),
                }
            }
            let sparse = session.ui_state.lock().await.available_models.len() <= 1;
            if sparse && self.daemon_connector.is_none() {
                self.warm_model_catalog_for_preset(session).await;
            }
            match self.apply_model_preset_with_retry(session, &preset_name).await {
                Ok(()) => needs_history_refresh = true,
                Err(err) => notices.push(StartupNotice::warning(format!(
                    "Could not apply --model-preset '{preset_name}': {err:#}"
                ))),
            }
            if let Some(model) = nonempty_str(explicit_model) {
                match apply_model(session, model.clone()).await {
                    Ok(()) => needs_history_refresh = true,
                    Err(err) => notices.push(StartupNotice::warning(format!(
                        "Could not apply --model '{model}': {err:#}"
                    ))),
                }
            }
        } else if requested_profile_name(provider_choice, provider_profile).is_some()
            || nonempty_str(explicit_model).is_some()
        {
            let current_provider = session.ui_state.lock().await.provider_name.clone();
            match session_model_spec(provider_choice, explicit_model, provider_profile, || {
                Ok(current_provider)
            }) {
                Ok(Some(spec)) => match apply_model(session, spec.clone()).await {
                    Ok(()) => needs_history_refresh = true,
                    Err(err) => notices.push(StartupNotice::warning(format!(
                        "Could not apply model '{spec}': {err:#}"
                    ))),
                },
                Ok(None) => {}
                Err(err) => notices.push(StartupNotice::warning(format!(
                    "Could not apply launch provider/model: {err:#}"
                ))),
            }
        }

        if plan.plan {
            notices.push(StartupNotice::info(
                "--plan only applies to a new session and was ignored for the resumed session",
            ));
        }
        if plan.goal.is_some() {
            notices.push(StartupNotice::info(
                "--goal only applies to a new session and was ignored for the resumed session",
            ));
        }
        apply_language_and_timezone(session, plan.language, plan.timezone, &mut notices).await;

        if needs_history_refresh {
            match request_history(session).await {
                Ok(history) => {
                    *session.ui_state.lock().await = SessionUiState::from_history_fields(
                        history.provider_name,
                        history.provider_model,
                        history.available_models,
                        history.reasoning_effort,
                    );
                }
                Err(err) => {
                    crate::logging::warn(&format!(
                        "ACP: failed to refresh history after resumed launch overrides: {err:#}"
                    ));
                }
            }
        }

        notices
    }

    async fn select_launch_provider_profile(
        &self,
        session: &DaemonSession,
        provider_choice: &ProviderChoice,
        profile: &str,
        fallback_model: Option<&str>,
    ) -> Result<bool> {
        let spec = match session_model_spec(provider_choice, None, Some(profile), || Ok(None)) {
            Ok(spec) => spec,
            Err(err) => match nonempty_str(fallback_model) {
                Some(model) => Some(profile_model_spec(profile, &model)),
                None => return Err(err),
            },
        };
        let Some(spec) = spec else {
            return Ok(false);
        };
        apply_model(session, spec).await?;
        Ok(true)
    }

    async fn warm_model_catalog_for_preset(&self, session: &DaemonSession) {
        for attempt in 0..3 {
            self.refresh_model_catalog_once(session, attempt == 0).await;
            let count = session.ui_state.lock().await.available_models.len();
            if count > 1 || attempt == 2 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    async fn apply_model_preset_with_retry(&self, session: &DaemonSession, preset_name: &str) -> Result<()> {
        let args = vec!["apply".to_owned(), preset_name.to_owned()];
        let first = run_startup_runtime_command(session, "modelpreset", args.clone()).await;
        match first {
            Ok(_) => Ok(()),
            Err(err)
                if err.to_string().contains("unavailable in the active provider profile")
                    && self.daemon_connector.is_none() =>
            {
                self.refresh_model_catalog_once(session, true).await;
                run_startup_runtime_command(session, "modelpreset", args)
                    .await
                    .map(|_| ())
            }
            Err(err) => Err(err),
        }
    }
}

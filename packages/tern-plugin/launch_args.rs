//! Shared launch argument parser and ACP override payload for handing
//! interactive `horon` and `horon-tui` invocations to `tern acp horon`.
//!
//! Compiled into both `horon-agent` and `horon-tui` using only `std` and
//! `serde_json` (no extra crate dependencies, no OS `#[cfg]` gates).

use serde_json::{Map, Value};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

/// Environment variable carrying one-shot Horon ACP launch overrides as JSON.
#[allow(dead_code)]
pub(crate) const ACP_LAUNCH_ENV: &str = "HORON_AGENT_ACP_LAUNCH_JSON";

/// Environment variable overriding the daemon socket path.
#[allow(dead_code)]
pub(crate) const SOCKET_ENV: &str = "HORON_AGENT_SOCKET";

/// Caller binary invoking the shared parser.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaunchMode {
    Tui,
    Cli,
}

/// Structured Horon session and daemon launch overrides carried across
/// `tern acp horon` into `horon acp` via [`ACP_LAUNCH_ENV`].
#[allow(dead_code)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AcpLaunchPayload {
    pub(crate) model_preset: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) plan: bool,
    pub(crate) goal: Option<String>,
    pub(crate) goal_budget: Option<u64>,
    pub(crate) language: Option<String>,
    pub(crate) timezone: Option<String>,
    pub(crate) provider: Option<String>,
    pub(crate) provider_profile: Option<String>,
    pub(crate) tool_profile: Option<String>,
    pub(crate) tools: Option<String>,
    pub(crate) disabled_tools: Option<String>,
    pub(crate) disable_base_tools: bool,
    pub(crate) mcp_tools: Option<String>,
    pub(crate) mcp_tools_token_threshold: Option<usize>,
    pub(crate) trust_workspace: bool,
    pub(crate) roles: Vec<String>,
    pub(crate) prewalk: Option<String>,
    pub(crate) no_prewalk: bool,
    pub(crate) no_context_files: bool,
    pub(crate) no_rules: bool,
    pub(crate) rules: Vec<String>,
    pub(crate) no_skills: bool,
    pub(crate) skills: Vec<String>,
    pub(crate) unforwarded: Vec<String>,
}

#[allow(dead_code)]
impl AcpLaunchPayload {
    /// True when no overrides or notices are present.
    pub(crate) fn is_empty(&self) -> bool {
        let Self {
            model_preset,
            model,
            plan,
            goal,
            goal_budget,
            language,
            timezone,
            provider,
            provider_profile,
            tool_profile,
            tools,
            disabled_tools,
            disable_base_tools,
            mcp_tools,
            mcp_tools_token_threshold,
            trust_workspace,
            roles,
            prewalk,
            no_prewalk,
            no_context_files,
            no_rules,
            rules,
            no_skills,
            skills,
            unforwarded,
        } = self;
        model_preset.is_none()
            && model.is_none()
            && !*plan
            && goal.is_none()
            && goal_budget.is_none()
            && language.is_none()
            && timezone.is_none()
            && provider.is_none()
            && provider_profile.is_none()
            && tool_profile.is_none()
            && tools.is_none()
            && disabled_tools.is_none()
            && !*disable_base_tools
            && mcp_tools.is_none()
            && mcp_tools_token_threshold.is_none()
            && !*trust_workspace
            && roles.is_empty()
            && prewalk.is_none()
            && !*no_prewalk
            && !*no_context_files
            && !*no_rules
            && rules.is_empty()
            && !*no_skills
            && skills.is_empty()
            && unforwarded.is_empty()
    }

    /// Encode non-default fields as a compact JSON object.
    pub(crate) fn to_json_value(&self) -> Value {
        let mut map = Map::new();
        insert_opt_str(&mut map, "model_preset", &self.model_preset);
        insert_opt_str(&mut map, "model", &self.model);
        insert_bool(&mut map, "plan", self.plan);
        insert_opt_str(&mut map, "goal", &self.goal);
        if let Some(budget) = self.goal_budget {
            map.insert("goal_budget".to_owned(), Value::from(budget));
        }
        insert_opt_str(&mut map, "language", &self.language);
        insert_opt_str(&mut map, "timezone", &self.timezone);
        insert_opt_str(&mut map, "provider", &self.provider);
        insert_opt_str(&mut map, "provider_profile", &self.provider_profile);
        insert_opt_str(&mut map, "tool_profile", &self.tool_profile);
        insert_opt_str(&mut map, "tools", &self.tools);
        insert_opt_str(&mut map, "disabled_tools", &self.disabled_tools);
        insert_bool(&mut map, "disable_base_tools", self.disable_base_tools);
        insert_opt_str(&mut map, "mcp_tools", &self.mcp_tools);
        if let Some(threshold) = self.mcp_tools_token_threshold {
            map.insert("mcp_tools_token_threshold".to_owned(), Value::from(threshold));
        }
        insert_bool(&mut map, "trust_workspace", self.trust_workspace);
        insert_vec(&mut map, "roles", &self.roles);
        insert_opt_str(&mut map, "prewalk", &self.prewalk);
        insert_bool(&mut map, "no_prewalk", self.no_prewalk);
        insert_bool(&mut map, "no_context_files", self.no_context_files);
        insert_bool(&mut map, "no_rules", self.no_rules);
        insert_vec(&mut map, "rules", &self.rules);
        insert_bool(&mut map, "no_skills", self.no_skills);
        insert_vec(&mut map, "skills", &self.skills);
        insert_vec(&mut map, "unforwarded", &self.unforwarded);
        Value::Object(map)
    }

    /// Serialize to compact JSON, returning `None` when [`Self::is_empty`] is true.
    pub(crate) fn to_json_string(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        match serde_json::to_string(&self.to_json_value()) {
            Ok(encoded) => Some(encoded),
            Err(_) => None,
        }
    }

    /// Parse a JSON object encoded by [`Self::to_json_value`].
    ///
    /// Rejects malformed JSON, non-object top-level values, and fields with
    /// mismatched JSON types. Unknown keys are ignored for forward compatibility.
    pub(crate) fn from_json_str(raw: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(raw).map_err(|error| format!("invalid ACP launch JSON: {error}"))?;
        let Some(obj) = value.as_object() else {
            return Err("ACP launch JSON must be a JSON object".to_owned());
        };
        Ok(Self {
            model_preset: read_opt_str(obj, "model_preset")?,
            model: read_opt_str(obj, "model")?,
            plan: read_bool(obj, "plan")?,
            goal: read_opt_str(obj, "goal")?,
            goal_budget: read_opt_u64(obj, "goal_budget")?,
            language: read_opt_str(obj, "language")?,
            timezone: read_opt_str(obj, "timezone")?,
            provider: read_opt_str(obj, "provider")?,
            provider_profile: read_opt_str(obj, "provider_profile")?,
            tool_profile: read_opt_str(obj, "tool_profile")?,
            tools: read_opt_str(obj, "tools")?,
            disabled_tools: read_opt_str(obj, "disabled_tools")?,
            disable_base_tools: read_bool(obj, "disable_base_tools")?,
            mcp_tools: read_opt_str(obj, "mcp_tools")?,
            mcp_tools_token_threshold: read_opt_usize(obj, "mcp_tools_token_threshold")?,
            trust_workspace: read_bool(obj, "trust_workspace")?,
            roles: read_str_vec(obj, "roles")?,
            prewalk: read_opt_str(obj, "prewalk")?,
            no_prewalk: read_bool(obj, "no_prewalk")?,
            no_context_files: read_bool(obj, "no_context_files")?,
            no_rules: read_bool(obj, "no_rules")?,
            rules: read_str_vec(obj, "rules")?,
            no_skills: read_bool(obj, "no_skills")?,
            skills: read_str_vec(obj, "skills")?,
            unforwarded: read_str_vec(obj, "unforwarded")?,
        })
    }
}

/// Resolved arguments and environment overrides for spawning `tern acp horon`.
#[allow(dead_code)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TernLaunchPlan {
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) tern_args: Vec<OsString>,
    pub(crate) socket: Option<OsString>,
    pub(crate) isolated_profile: Option<String>,
    pub(crate) extra_env: Vec<(String, OsString)>,
    pub(crate) payload: AcpLaunchPayload,
}

#[allow(dead_code)]
impl TernLaunchPlan {
    /// Combined child environment overrides: `extra_env`, [`SOCKET_ENV`] when
    /// set, and [`ACP_LAUNCH_ENV`] when [`Self::payload`] is non-empty.
    pub(crate) fn env_overrides(&self) -> Vec<(String, OsString)> {
        let mut env = self.extra_env.clone();
        if let Some(socket) = &self.socket {
            env.push((SOCKET_ENV.to_owned(), socket.clone()));
        }
        if let Some(json) = self.payload.to_json_string() {
            env.push((ACP_LAUNCH_ENV.to_owned(), OsString::from(json)));
        }
        env
    }
}

/// Result of parsing CLI/TUI arguments for Tern ACP handoff.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParseOutcome {
    Handoff(TernLaunchPlan),
    Bypass,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionSelector {
    Continue,
    Sessions,
    Resume(String),
}

enum ValueRead {
    Present(OsString),
    Missing { inline_empty: bool },
}

/// Parse interactive `horon` or `horon-tui` arguments into a [`TernLaunchPlan`],
/// or return [`ParseOutcome::Bypass`] when an explicit bypass flag is present.
#[allow(dead_code)]
pub(crate) fn parse_launch_args<I>(
    args: I,
    mode: LaunchMode,
    resolve_resume: impl Fn(&str) -> Option<String>,
) -> ParseOutcome
where
    I: IntoIterator<Item = OsString>,
{
    let mut iter = args.into_iter().peekable();
    let mut plan = TernLaunchPlan::default();
    let mut add_dirs: Vec<OsString> = Vec::new();
    let mut session_selector: Option<SessionSelector> = None;
    let mut model: Option<String> = None;
    let mut effort: Option<String> = None;
    let mut acp_mode: Option<String> = None;
    let mut prompt: Option<String> = None;
    let mut positionals: Vec<String> = Vec::new();

    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            plan.payload.unforwarded.push(arg.to_string_lossy().into_owned());
            continue;
        };

        if text == "--" {
            for rest in iter {
                let value = rest.to_string_lossy();
                if !value.is_empty() {
                    positionals.push(value.into_owned());
                }
            }
            break;
        }

        if !text.starts_with('-') || text == "-" {
            if !text.is_empty() {
                positionals.push(text.to_owned());
            }
            continue;
        }

        let (flag, inline) = match text.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (text, None),
        };

        if is_bypass_flag(flag, inline, mode, iter.peek().map(OsString::as_os_str)) {
            return ParseOutcome::Bypass;
        }

        match flag {
            "--cwd" | "-C" => match take_required_value(inline, &mut iter) {
                ValueRead::Present(val) => plan.cwd = Some(PathBuf::from(val)),
                ValueRead::Missing { inline_empty } => {
                    record_missing_value(&mut plan.payload.unforwarded, flag, inline_empty);
                }
            },
            "--add-dir" => match take_required_value(inline, &mut iter) {
                ValueRead::Present(val) => add_dirs.push(val),
                ValueRead::Missing { inline_empty } => {
                    record_missing_value(&mut plan.payload.unforwarded, flag, inline_empty);
                }
            },
            "--continue" => {
                if let Some(value) = inline {
                    plan.payload
                        .unforwarded
                        .push(format!("--continue={value} (unexpected value)"));
                } else if session_selector.is_none() {
                    session_selector = Some(SessionSelector::Continue);
                } else {
                    plan.payload
                        .unforwarded
                        .push("--continue (conflicting session selector)".to_owned());
                }
            }
            "--resume" => {
                if let Some(value) = inline {
                    if value.is_empty() {
                        record_missing_value(&mut plan.payload.unforwarded, flag, true);
                    } else if session_selector.is_none() {
                        let resolved = resolve_resume(value).unwrap_or_else(|| value.to_owned());
                        session_selector = Some(SessionSelector::Resume(resolved));
                    } else {
                        plan.payload
                            .unforwarded
                            .push(format!("--resume={value} (conflicting session selector)"));
                    }
                } else {
                    let next_value = match iter.peek() {
                        Some(next) if !next.is_empty() && !starts_with_dash(next) => iter.next(),
                        _ => None,
                    };
                    if let Some(raw) = next_value {
                        match raw.into_string() {
                            Ok(value) => {
                                if session_selector.is_none() {
                                    let resolved = resolve_resume(&value).unwrap_or(value);
                                    session_selector = Some(SessionSelector::Resume(resolved));
                                } else {
                                    plan.payload
                                        .unforwarded
                                        .push(format!("--resume {value} (conflicting session selector)"));
                                }
                            }
                            Err(invalid) => {
                                plan.payload
                                    .unforwarded
                                    .push(format!("--resume {} (non-UTF-8 value)", invalid.to_string_lossy()));
                            }
                        }
                    } else if session_selector.is_none() {
                        session_selector = Some(SessionSelector::Sessions);
                    } else {
                        plan.payload
                            .unforwarded
                            .push("--resume (conflicting session selector)".to_owned());
                    }
                }
            }
            "--session" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    if session_selector.is_none() {
                        let resolved = resolve_resume(&value).unwrap_or(value);
                        session_selector = Some(SessionSelector::Resume(resolved));
                    } else if inline.is_some() {
                        plan.payload
                            .unforwarded
                            .push(format!("--session={value} (conflicting session selector)"));
                    } else {
                        plan.payload
                            .unforwarded
                            .push(format!("--session {value} (conflicting session selector)"));
                    }
                }
            }
            "--model" | "-m" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    model = Some(value.clone());
                    plan.payload.model = Some(value);
                }
            }
            "--effort" | "--thinking" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    effort = Some(value);
                }
            }
            "--mode" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    if matches!(value.as_str(), "default" | "ask-commands" | "auto") {
                        acp_mode = Some(value);
                    } else {
                        plan.payload
                            .unforwarded
                            .push(format!("--mode {value} (unsupported ACP mode)"));
                    }
                }
            }
            "--prompt" => {
                let raw = if let Some(value) = inline {
                    if value.is_empty() {
                        record_missing_value(&mut plan.payload.unforwarded, flag, true);
                        continue;
                    }
                    OsString::from(value)
                } else {
                    match iter.peek() {
                        Some(next) if !next.is_empty() => match iter.next() {
                            Some(value) => value,
                            None => {
                                record_missing_value(&mut plan.payload.unforwarded, flag, false);
                                continue;
                            }
                        },
                        _ => {
                            record_missing_value(&mut plan.payload.unforwarded, flag, false);
                            continue;
                        }
                    }
                };
                let value = match raw.into_string() {
                    Ok(value) => value,
                    Err(invalid) => {
                        plan.payload
                            .unforwarded
                            .push(format!("--prompt {} (non-UTF-8 value)", invalid.to_string_lossy()));
                        continue;
                    }
                };
                if prompt.is_some() {
                    if inline.is_some() {
                        plan.payload
                            .unforwarded
                            .push(format!("--prompt={value} (duplicate prompt)"));
                    } else {
                        plan.payload
                            .unforwarded
                            .push(format!("--prompt {value} (duplicate prompt)"));
                    }
                } else {
                    prompt = Some(value);
                }
            }
            "--model-preset" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.model_preset = Some(value);
                }
            }
            "--plan" => apply_bool_flag(flag, inline, &mut plan.payload.plan, &mut plan.payload.unforwarded),
            "--goal" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    if value.trim().is_empty() {
                        if inline.is_some() {
                            plan.payload.unforwarded.push("--goal= (empty value)".to_owned());
                        } else {
                            plan.payload.unforwarded.push("--goal (empty value)".to_owned());
                        }
                    } else {
                        plan.payload.goal = Some(value);
                    }
                }
            }
            "--goal-budget" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    match value.trim().parse::<u64>() {
                        Ok(budget) if budget > 0 => plan.payload.goal_budget = Some(budget),
                        _ => plan
                            .payload
                            .unforwarded
                            .push(format!("--goal-budget {value} (expected positive integer)")),
                    }
                }
            }
            "--language" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.language = Some(value);
                }
            }
            "--timezone" | "--tz" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.timezone = Some(value);
                }
            }
            "--provider" | "-p" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.provider = Some(value);
                }
            }
            "--provider-profile" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.provider_profile = Some(value);
                }
            }
            "--tool-profile" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.tool_profile = Some(value);
                }
            }
            "--tools" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.tools = Some(value);
                }
            }
            "--disabled-tools" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.disabled_tools = Some(value);
                }
            }
            "--disable-base-tools" => apply_bool_flag(
                flag,
                inline,
                &mut plan.payload.disable_base_tools,
                &mut plan.payload.unforwarded,
            ),
            "--mcp-tools" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.mcp_tools = Some(value);
                }
            }
            "--mcp-tools-token-threshold" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    match value.trim().parse::<usize>() {
                        Ok(threshold) => plan.payload.mcp_tools_token_threshold = Some(threshold),
                        Err(_) => plan.payload.unforwarded.push(format!(
                            "--mcp-tools-token-threshold {value} (expected non-negative integer)"
                        )),
                    }
                }
            }
            "--trust-workspace" => apply_bool_flag(
                flag,
                inline,
                &mut plan.payload.trust_workspace,
                &mut plan.payload.unforwarded,
            ),
            "--role" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.roles.push(value);
                }
            }
            "--prewalk" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.prewalk = Some(value);
                }
            }
            "--no-prewalk" => apply_bool_flag(
                flag,
                inline,
                &mut plan.payload.no_prewalk,
                &mut plan.payload.unforwarded,
            ),
            "--no-context-files" => apply_bool_flag(
                flag,
                inline,
                &mut plan.payload.no_context_files,
                &mut plan.payload.unforwarded,
            ),
            "--no-rules" => apply_bool_flag(flag, inline, &mut plan.payload.no_rules, &mut plan.payload.unforwarded),
            "--rules" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.rules.push(value);
                }
            }
            "--no-skills" => apply_bool_flag(flag, inline, &mut plan.payload.no_skills, &mut plan.payload.unforwarded),
            "--skills" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.skills.push(value);
                }
            }
            "--socket" => match take_required_value(inline, &mut iter) {
                ValueRead::Present(val) => plan.socket = Some(val),
                ValueRead::Missing { inline_empty } => {
                    record_missing_value(&mut plan.payload.unforwarded, flag, inline_empty);
                }
            },
            "--isolated-profile" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    match mode {
                        LaunchMode::Cli => plan.isolated_profile = Some(value),
                        LaunchMode::Tui => plan
                            .payload
                            .unforwarded
                            .push(format!("--isolated-profile {value} (only supported via horon CLI)")),
                    }
                }
            }
            "--remote-working-dir" => {
                if let Some(value) = take_required_string(flag, inline, &mut iter, &mut plan.payload.unforwarded) {
                    plan.payload.unforwarded.push(format!(
                        "--remote-working-dir {value} (not applicable in Tern ACP chat)"
                    ));
                }
            }
            "--auto-update" => {
                if let Some(value) = inline
                    && !matches!(value, "true" | "false")
                {
                    plan.payload
                        .unforwarded
                        .push(format!("--auto-update={value} (unexpected value)"));
                }
            }
            "--no-update" | "--quiet" | "--no-selfdev" => {
                if let Some(value) = inline {
                    plan.payload
                        .unforwarded
                        .push(format!("{flag}={value} (unexpected value)"));
                }
            }
            "--trace" => {
                if let Some(value) = inline {
                    plan.payload
                        .unforwarded
                        .push(format!("--trace={value} (CLI-only flag)"));
                } else {
                    plan.payload.unforwarded.push("--trace (CLI-only flag)".to_owned());
                }
            }
            "--hide-thinking" | "--no-title" => {
                if let Some(value) = inline {
                    plan.payload
                        .unforwarded
                        .push(format!("{flag}={value} (TUI-only display option)"));
                } else {
                    plan.payload
                        .unforwarded
                        .push(format!("{flag} (TUI-only display option)"));
                }
            }
            "--config" | "--motion" | "--spinner-interval" | "--max-fps" => {
                match take_required_value(inline, &mut iter) {
                    ValueRead::Present(val) => {
                        plan.payload
                            .unforwarded
                            .push(format!("{flag} {} (TUI-only display option)", val.to_string_lossy()));
                    }
                    ValueRead::Missing { inline_empty } => {
                        record_missing_value(&mut plan.payload.unforwarded, flag, inline_empty);
                    }
                }
            }
            _ => {
                if inline.is_some() {
                    plan.payload.unforwarded.push(text.to_owned());
                } else {
                    match iter.peek() {
                        Some(next) if !next.is_empty() && !starts_with_dash(next) => {
                            if let Some(val) = iter.next() {
                                plan.payload
                                    .unforwarded
                                    .push(format!("{text} {}", val.to_string_lossy()));
                            }
                        }
                        _ => plan.payload.unforwarded.push(text.to_owned()),
                    }
                }
            }
        }
    }

    if !positionals.is_empty() {
        let joined = positionals.join(" ");
        if prompt.is_none() {
            prompt = Some(joined);
        } else {
            plan.payload
                .unforwarded
                .push(format!("extra positional arguments: {joined}"));
        }
    }

    if plan.payload.goal.is_some() != plan.payload.goal_budget.is_some() {
        if plan.payload.goal.is_some() {
            plan.payload.goal = None;
            plan.payload
                .unforwarded
                .push("--goal (requires --goal-budget)".to_owned());
        } else {
            plan.payload.goal_budget = None;
            plan.payload
                .unforwarded
                .push("--goal-budget (requires --goal)".to_owned());
        }
    }

    let has_session_selector = session_selector.is_some();
    if plan.payload.plan && has_session_selector {
        plan.payload.plan = false;
        plan.payload
            .unforwarded
            .push("--plan (only applies to a new session)".to_owned());
    }
    if plan.payload.goal.is_some() && has_session_selector {
        plan.payload.goal = None;
        plan.payload.goal_budget = None;
        plan.payload
            .unforwarded
            .push("--goal (only applies to a new session)".to_owned());
    }

    for dir in add_dirs {
        plan.tern_args.push(OsString::from("--add-dir"));
        plan.tern_args.push(dir);
    }
    if let Some(selector) = session_selector {
        match selector {
            SessionSelector::Continue => plan.tern_args.push(OsString::from("--continue")),
            SessionSelector::Sessions => plan.tern_args.push(OsString::from("--sessions")),
            SessionSelector::Resume(id) => {
                plan.tern_args.push(OsString::from("--resume"));
                plan.tern_args.push(OsString::from(id));
            }
        }
    }
    if let Some(model) = model {
        plan.tern_args.push(OsString::from("--model"));
        plan.tern_args.push(OsString::from(model));
    }
    if let Some(effort) = effort {
        plan.tern_args.push(OsString::from("--effort"));
        plan.tern_args.push(OsString::from(effort));
    }
    if let Some(acp_mode) = acp_mode {
        plan.tern_args.push(OsString::from("--mode"));
        plan.tern_args.push(OsString::from(acp_mode));
    }
    if let Some(prompt) = prompt {
        plan.tern_args.push(OsString::from("--prompt"));
        plan.tern_args.push(OsString::from(prompt));
    }

    ParseOutcome::Handoff(plan)
}

fn is_bypass_flag(flag: &str, inline: Option<&str>, mode: LaunchMode, next: Option<&OsStr>) -> bool {
    if inline.is_none() && matches!(flag, "--help" | "-h" | "--version" | "-V") {
        return true;
    }
    match mode {
        LaunchMode::Tui => flag == "--gallery",
        LaunchMode::Cli => {
            if inline.is_none() && flag == "--show-profile" {
                return true;
            }
            if flag == "--ssh" {
                return true;
            }
            if flag == "--mode" {
                if inline == Some("rpc") {
                    return true;
                }
                if inline.is_none() && next.and_then(OsStr::to_str) == Some("rpc") {
                    return true;
                }
            }
            false
        }
    }
}

fn starts_with_dash(arg: &OsStr) -> bool {
    arg.to_string_lossy().starts_with('-')
}

fn take_required_value(
    inline: Option<&str>,
    iter: &mut std::iter::Peekable<impl Iterator<Item = OsString>>,
) -> ValueRead {
    if let Some(value) = inline {
        if value.is_empty() {
            return ValueRead::Missing { inline_empty: true };
        }
        return ValueRead::Present(OsString::from(value));
    }
    match iter.peek() {
        Some(next) if !next.is_empty() && !starts_with_dash(next) => match iter.next() {
            Some(value) => ValueRead::Present(value),
            None => ValueRead::Missing { inline_empty: false },
        },
        _ => ValueRead::Missing { inline_empty: false },
    }
}

fn record_missing_value(unforwarded: &mut Vec<String>, flag: &str, inline_empty: bool) {
    if inline_empty {
        unforwarded.push(format!("{flag}= (empty value)"));
    } else {
        unforwarded.push(format!("{flag} (missing value)"));
    }
}

fn take_required_string(
    flag: &str,
    inline: Option<&str>,
    iter: &mut std::iter::Peekable<impl Iterator<Item = OsString>>,
    unforwarded: &mut Vec<String>,
) -> Option<String> {
    match take_required_value(inline, iter) {
        ValueRead::Present(raw) => match raw.into_string() {
            Ok(text) => Some(text),
            Err(invalid) => {
                unforwarded.push(format!("{flag} {} (non-UTF-8 value)", invalid.to_string_lossy()));
                None
            }
        },
        ValueRead::Missing { inline_empty } => {
            record_missing_value(unforwarded, flag, inline_empty);
            None
        }
    }
}

fn apply_bool_flag(flag: &str, inline: Option<&str>, target: &mut bool, unforwarded: &mut Vec<String>) {
    if let Some(value) = inline {
        unforwarded.push(format!("{flag}={value} (unexpected value)"));
    } else {
        *target = true;
    }
}

fn insert_opt_str(map: &mut Map<String, Value>, key: &str, value: &Option<String>) {
    if let Some(text) = value {
        map.insert(key.to_owned(), Value::String(text.clone()));
    }
}

fn insert_bool(map: &mut Map<String, Value>, key: &str, value: bool) {
    if value {
        map.insert(key.to_owned(), Value::Bool(true));
    }
}

fn insert_vec(map: &mut Map<String, Value>, key: &str, items: &[String]) {
    if !items.is_empty() {
        let encoded = items.iter().cloned().map(Value::String).collect();
        map.insert(key.to_owned(), Value::Array(encoded));
    }
}

fn read_opt_str(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("ACP launch JSON field `{key}` must be a string")),
    }
}

fn read_bool(obj: &Map<String, Value>, key: &str) -> Result<bool, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(format!("ACP launch JSON field `{key}` must be a boolean")),
    }
}

fn read_opt_u64(obj: &Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => match number.as_u64() {
            Some(value) => Ok(Some(value)),
            None => Err(format!("ACP launch JSON field `{key}` must be a non-negative integer")),
        },
        Some(_) => Err(format!("ACP launch JSON field `{key}` must be a non-negative integer")),
    }
}

fn read_opt_usize(obj: &Map<String, Value>, key: &str) -> Result<Option<usize>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => match number.as_u64() {
            Some(value) => match usize::try_from(value) {
                Ok(parsed) => Ok(Some(parsed)),
                Err(_) => Err(format!("ACP launch JSON field `{key}` exceeds usize range")),
            },
            None => Err(format!("ACP launch JSON field `{key}` must be a non-negative integer")),
        },
        Some(_) => Err(format!("ACP launch JSON field `{key}` must be a non-negative integer")),
    }
}

fn read_str_vec(obj: &Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(format!("ACP launch JSON field `{key}` must contain only strings"));
                };
                out.push(text.to_owned());
            }
            Ok(out)
        }
        Some(_) => Err(format!("ACP launch JSON field `{key}` must be an array of strings")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(args: &[&str], mode: LaunchMode) -> ParseOutcome {
        parse_launch_args(args.iter().map(OsString::from), mode, |_| None)
    }

    fn handoff(args: &[&str], mode: LaunchMode) -> TernLaunchPlan {
        match parse(args, mode) {
            ParseOutcome::Handoff(plan) => plan,
            ParseOutcome::Bypass => panic!("expected handoff for {args:?}"),
        }
    }

    #[test]
    fn payload_json_roundtrip_omits_defaults_and_rejects_malformed_json() {
        let empty = AcpLaunchPayload::default();
        assert!(empty.is_empty());
        assert_eq!(empty.to_json_value(), json!({}));
        assert_eq!(empty.to_json_string(), None);
        assert_eq!(AcpLaunchPayload::from_json_str("{}").expect("empty object"), empty);

        let full = AcpLaunchPayload {
            model_preset: Some("astra-high".to_owned()),
            model: Some("gpt-5".to_owned()),
            plan: true,
            goal: Some("ship".to_owned()),
            goal_budget: Some(50_000),
            language: Some("ko".to_owned()),
            timezone: Some("Asia/Seoul".to_owned()),
            provider: Some("openai-compatible".to_owned()),
            provider_profile: Some("work".to_owned()),
            tool_profile: Some("full".to_owned()),
            tools: Some("bash,read".to_owned()),
            disabled_tools: Some("write".to_owned()),
            disable_base_tools: true,
            mcp_tools: Some("deferred".to_owned()),
            mcp_tools_token_threshold: Some(4096),
            trust_workspace: true,
            roles: vec!["plan=o3".to_owned(), "aux=gpt-5-mini".to_owned()],
            prewalk: Some("role:aux".to_owned()),
            no_prewalk: true,
            no_context_files: true,
            no_rules: true,
            rules: vec!["rust*".to_owned()],
            no_skills: true,
            skills: vec!["git*".to_owned()],
            unforwarded: vec!["--foo=bar".to_owned()],
        };
        assert!(!full.is_empty());
        let encoded = full.to_json_string().expect("non-empty JSON");
        assert_eq!(AcpLaunchPayload::from_json_str(&encoded).expect("roundtrip"), full);

        // Compact output omits unset fields, and unknown keys are ignored on parse.
        let minimal = AcpLaunchPayload {
            model_preset: Some("astra-high".to_owned()),
            ..AcpLaunchPayload::default()
        };
        assert_eq!(minimal.to_json_value(), json!({"model_preset": "astra-high"}));
        assert_eq!(
            AcpLaunchPayload::from_json_str(r#"{"model_preset":"astra-high","future_flag":123}"#)
                .expect("forward-compatible parse"),
            minimal
        );

        for malformed in [
            "",
            "{not json",
            "[]",
            "42",
            "\"hello\"",
            "null",
            "true",
            r#"{"plan":"yes"}"#,
            r#"{"goal_budget":-5}"#,
            r#"{"goal_budget":"100"}"#,
            r#"{"mcp_tools_token_threshold":-1}"#,
            r#"{"roles":"not-array"}"#,
            r#"{"roles":[123]}"#,
            r#"{"model_preset":true}"#,
        ] {
            assert!(
                AcpLaunchPayload::from_json_str(malformed).is_err(),
                "expected error for malformed JSON: {malformed}"
            );
        }
    }

    #[test]
    fn parse_launch_args_translates_tern_flags_payload_and_env_overrides() {
        let plan = handoff(
            &[
                "-C",
                "/tmp/proj",
                "--add-dir=/tmp/a",
                "--add-dir",
                "/tmp/b",
                "--model-preset=astra-high",
                "-m",
                "first-model",
                "--model=second-model",
                "--thinking",
                "high",
                "--mode=ask-commands",
                "--plan",
                "--goal",
                "finish migration",
                "--goal-budget=12000",
                "--language=ko",
                "--tz",
                "Asia/Seoul",
                "-p",
                "work",
                "--provider-profile=work-alt",
                "--tool-profile",
                "full",
                "--tools=bash,read",
                "--disabled-tools",
                "webfetch",
                "--disable-base-tools",
                "--mcp-tools=deferred",
                "--mcp-tools-token-threshold=2048",
                "--trust-workspace",
                "--role",
                "plan=o3",
                "--role=aux=mini",
                "--prewalk=role:aux",
                "--no-prewalk",
                "--no-context-files",
                "--no-rules",
                "--rules=rust*",
                "--no-skills",
                "--skills=deploy*",
                "--socket",
                "/tmp/horon.sock",
                "--isolated-profile=sandbox",
            ],
            LaunchMode::Cli,
        );

        assert_eq!(plan.cwd, Some(PathBuf::from("/tmp/proj")));
        assert_eq!(plan.socket, Some(OsString::from("/tmp/horon.sock")));
        assert_eq!(plan.isolated_profile.as_deref(), Some("sandbox"));
        assert_eq!(
            plan.tern_args,
            vec![
                OsString::from("--add-dir"),
                OsString::from("/tmp/a"),
                OsString::from("--add-dir"),
                OsString::from("/tmp/b"),
                OsString::from("--model"),
                OsString::from("second-model"),
                OsString::from("--effort"),
                OsString::from("high"),
                OsString::from("--mode"),
                OsString::from("ask-commands"),
            ]
        );
        assert_eq!(plan.payload.model_preset.as_deref(), Some("astra-high"));
        assert_eq!(plan.payload.model.as_deref(), Some("second-model"));
        assert!(plan.payload.plan);
        assert_eq!(plan.payload.goal.as_deref(), Some("finish migration"));
        assert_eq!(plan.payload.goal_budget, Some(12000));
        assert_eq!(plan.payload.language.as_deref(), Some("ko"));
        assert_eq!(plan.payload.timezone.as_deref(), Some("Asia/Seoul"));
        assert_eq!(plan.payload.provider.as_deref(), Some("work"));
        assert_eq!(plan.payload.provider_profile.as_deref(), Some("work-alt"));
        assert_eq!(plan.payload.tool_profile.as_deref(), Some("full"));
        assert_eq!(plan.payload.tools.as_deref(), Some("bash,read"));
        assert_eq!(plan.payload.disabled_tools.as_deref(), Some("webfetch"));
        assert!(plan.payload.disable_base_tools);
        assert_eq!(plan.payload.mcp_tools.as_deref(), Some("deferred"));
        assert_eq!(plan.payload.mcp_tools_token_threshold, Some(2048));
        assert!(plan.payload.trust_workspace);
        assert_eq!(plan.payload.roles, vec!["plan=o3", "aux=mini"]);
        assert_eq!(plan.payload.prewalk.as_deref(), Some("role:aux"));
        assert!(plan.payload.no_prewalk);
        assert!(plan.payload.no_context_files);
        assert!(plan.payload.no_rules);
        assert_eq!(plan.payload.rules, vec!["rust*"]);
        assert!(plan.payload.no_skills);
        assert_eq!(plan.payload.skills, vec!["deploy*"]);
        assert!(plan.payload.unforwarded.is_empty());

        let env = plan.env_overrides();
        assert_eq!(env.len(), 2);
        assert_eq!(env[0], (SOCKET_ENV.to_owned(), OsString::from("/tmp/horon.sock")));
        assert_eq!(env[1].0, ACP_LAUNCH_ENV);
        let decoded = AcpLaunchPayload::from_json_str(env[1].1.to_str().expect("utf8")).expect("decode");
        assert_eq!(decoded, plan.payload);

        // In TUI mode, --isolated-profile is recorded in unforwarded rather than captured.
        let tui_plan = handoff(&["--isolated-profile", "sandbox"], LaunchMode::Tui);
        assert_eq!(tui_plan.isolated_profile, None);
        assert_eq!(
            tui_plan.payload.unforwarded,
            vec!["--isolated-profile sandbox (only supported via horon CLI)"]
        );
    }

    #[test]
    fn parse_launch_args_handles_bypass_flags_per_mode_and_double_dash() {
        for flag in ["--help", "-h", "--version", "-V"] {
            assert_eq!(parse(&[flag], LaunchMode::Cli), ParseOutcome::Bypass);
            assert_eq!(parse(&[flag], LaunchMode::Tui), ParseOutcome::Bypass);
        }
        for args in [&["--gallery"][..], &["--gallery=composer"][..], &["--gallery="][..]] {
            assert_eq!(parse(args, LaunchMode::Tui), ParseOutcome::Bypass);
            assert!(matches!(parse(args, LaunchMode::Cli), ParseOutcome::Handoff(_)));
        }
        for args in [
            &["--show-profile"][..],
            &["--ssh", "host"][..],
            &["--ssh=host"][..],
            &["--mode", "rpc"][..],
            &["--mode=rpc"][..],
        ] {
            assert_eq!(parse(args, LaunchMode::Cli), ParseOutcome::Bypass);
            assert!(matches!(parse(args, LaunchMode::Tui), ParseOutcome::Handoff(_)));
        }

        // `--` ends option parsing so bypass-looking tokens become prompt text.
        let after_dd = handoff(&["--", "--help", "--version"], LaunchMode::Cli);
        assert_eq!(
            after_dd.tern_args,
            vec![OsString::from("--prompt"), OsString::from("--help --version")]
        );
    }

    #[test]
    fn parse_launch_args_handles_resume_session_continue_and_conflicts() {
        let bare = handoff(&["--resume"], LaunchMode::Cli);
        assert_eq!(bare.tern_args, vec![OsString::from("--sessions")]);

        let resolved = match parse_launch_args(
            ["--resume", "fox"].into_iter().map(OsString::from),
            LaunchMode::Cli,
            |id| Some(format!("full-{id}")),
        ) {
            ParseOutcome::Handoff(plan) => plan,
            ParseOutcome::Bypass => panic!("expected handoff"),
        };
        assert_eq!(
            resolved.tern_args,
            vec![OsString::from("--resume"), OsString::from("full-fox")]
        );

        let conflict = handoff(&["--continue", "--resume", "abc", "--session=s2"], LaunchMode::Cli);
        assert_eq!(conflict.tern_args, vec![OsString::from("--continue")]);
        assert_eq!(
            conflict.payload.unforwarded,
            vec![
                "--resume abc (conflicting session selector)",
                "--session=s2 (conflicting session selector)",
            ]
        );

        // --plan and --goal only apply to new sessions.
        let resumed_with_new_only = handoff(
            &["--session=s1", "--plan", "--goal", "ship", "--goal-budget", "100"],
            LaunchMode::Tui,
        );
        assert_eq!(
            resumed_with_new_only.tern_args,
            vec![OsString::from("--resume"), OsString::from("s1")]
        );
        assert!(!resumed_with_new_only.payload.plan);
        assert_eq!(resumed_with_new_only.payload.goal, None);
        assert_eq!(resumed_with_new_only.payload.goal_budget, None);
        assert_eq!(
            resumed_with_new_only.payload.unforwarded,
            vec![
                "--plan (only applies to a new session)",
                "--goal (only applies to a new session)",
            ]
        );
    }

    #[test]
    fn parse_launch_args_records_missing_values_invalid_numbers_unknown_and_tui_flags() {
        let plan = handoff(
            &[
                "--cwd=",
                "--model-preset=",
                "--resume=",
                "--add-dir",
                "--plan",
                "--goal",
                "only-goal",
                "--goal-budget",
                "0",
                "--mcp-tools-token-threshold=abc",
                "--mode",
                "weird",
                "--remote-working-dir=/srv/app",
                "--no-update",
                "--auto-update=false",
                "--trace",
                "--hide-thinking",
                "--motion",
                "reduced",
                "--unknown-flag=1",
                "--mystery",
                "val",
                "FOO=bar",
                "-",
            ],
            LaunchMode::Cli,
        );

        assert!(plan.payload.plan);
        assert_eq!(plan.payload.goal, None);
        assert_eq!(plan.payload.goal_budget, None);
        assert_eq!(
            plan.tern_args,
            vec![OsString::from("--prompt"), OsString::from("FOO=bar -")]
        );
        assert_eq!(
            plan.payload.unforwarded,
            vec![
                "--cwd= (empty value)",
                "--model-preset= (empty value)",
                "--resume= (empty value)",
                "--add-dir (missing value)",
                "--goal-budget 0 (expected positive integer)",
                "--mcp-tools-token-threshold abc (expected non-negative integer)",
                "--mode weird (unsupported ACP mode)",
                "--remote-working-dir /srv/app (not applicable in Tern ACP chat)",
                "--trace (CLI-only flag)",
                "--hide-thinking (TUI-only display option)",
                "--motion reduced (TUI-only display option)",
                "--unknown-flag=1",
                "--mystery val",
                "--goal (requires --goal-budget)",
            ]
        );

        // --prompt takes values starting with '-', records duplicates, and reports extra positionals.
        let prompt_plan = handoff(
            &["--prompt", "-leading-dash", "--prompt=second", "extra"],
            LaunchMode::Cli,
        );
        assert_eq!(
            prompt_plan.tern_args,
            vec![OsString::from("--prompt"), OsString::from("-leading-dash")]
        );
        assert_eq!(
            prompt_plan.payload.unforwarded,
            vec![
                "--prompt=second (duplicate prompt)",
                "extra positional arguments: extra",
            ]
        );
    }
}

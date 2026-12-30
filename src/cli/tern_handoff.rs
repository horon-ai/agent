//! Automatic Tern registration and direct GUI chat handoff for `horon`.
//!
//! When a user installs or updates Horon, or launches bare `horon` inside a
//! Tern terminal pane, Horon registers itself in Tern's `settings.json`
//! (`agents.custom[]`) and hands the interactive session straight to
//! `tern acp horon` — giving native Tern GUI chat on every Tern version that
//! supports `tern acp` without requiring a separate Tern plugin or restart.

use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use clap::CommandFactory;

use super::args::Args;
use super::provider_init::ProviderChoice;

#[allow(dead_code)] // Shared with `horon-tui`; not every helper is called by `horon-agent`.
#[path = "../../packages/tern-plugin/settings.rs"]
mod settings;

pub(super) use settings::launch_args;
use settings::launch_args::{AcpLaunchPayload, LaunchMode, ParseOutcome, TernLaunchPlan};

fn tern_config_dir() -> Option<PathBuf> {
    let env_dir = env::var_os("TERN_CONFIG_DIR");
    let os_default = horon_agent_platform::paths::user_config_dir(settings::tern_config_app_name());
    settings::resolve_config_dir(env_dir.as_deref(), os_default)
}

fn installed_launcher_path() -> Option<PathBuf> {
    if let Ok(aliases) = crate::build::launcher_alias_paths()
        && let Some(horon) = aliases.into_iter().find(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| settings::executable_stem(name) == "horon")
                && path.is_file()
        })
    {
        return Some(horon);
    }
    match crate::build::launcher_binary_path() {
        Ok(path) if path.is_file() => Some(path),
        _ => match env::current_exe() {
            Ok(path) if path.is_file() => Some(path),
            _ => None,
        },
    }
}

/// Run after a verified release install or update activates the stable launcher.
pub(super) fn register_after_install() {
    if env::var_os("HORON_NO_TERN").is_some() || env::var_os("HORON_NO_SETUP").is_some() || env::var_os("CI").is_some()
    {
        return;
    }
    let Some(config_dir) = tern_config_dir() else {
        return;
    };
    let tern_bin = settings::resolve_tern_binary_from_env();
    if !config_dir.is_dir() && tern_bin.is_none() {
        return;
    }
    let launcher = installed_launcher_path();
    let path_env = env::var_os("PATH");
    let Some(command) =
        settings::select_registered_command(launcher.as_deref(), launcher.as_deref(), path_env.as_deref())
    else {
        return;
    };
    match settings::register_horon(&config_dir, &command, tern_bin.is_some(), path_env.as_deref()) {
        Ok(outcome @ (settings::Registration::Added(_) | settings::Registration::Updated(_))) => {
            if let Some(tern) = tern_bin.as_deref() {
                settings::reload_tern_config_best_effort(tern);
            }
            if matches!(outcome, settings::Registration::Added(_)) {
                eprintln!("Registered Horon in Tern.");
            }
        }
        Ok(settings::Registration::Conflict) => {
            crate::logging::warn(
                "Tern configuration already defines a custom agent with id 'horon' for another command; leaving it unchanged.",
            );
        }
        Ok(settings::Registration::Preserved(_) | settings::Registration::Skipped) => {}
        Err(error) => {
            // Report only the kind: settings.json may hold private command arguments or env.
            eprintln!(
                "Tern configuration was not updated ({:?}). Horon was installed.",
                error.kind()
            );
        }
    }
}

/// Whether `args` is a bare interactive launch that can hand off to
/// `tern acp horon`.
pub(super) fn is_eligible_args(args: &Args) -> bool {
    args.command.is_none() && args.ssh.is_none() && args.mode.as_deref() != Some("rpc") && !args.show_profile
}

fn build_launch_plan(args: &Args, resolve_resume: impl Fn(&str) -> Option<String>) -> TernLaunchPlan {
    let mut tern_args = Vec::new();
    let mut unforwarded = Vec::new();

    for dir in &args.add_dir {
        tern_args.push(OsString::from("--add-dir"));
        tern_args.push(OsString::from(dir));
    }

    let has_session_selector = args.continue_latest || args.resume.is_some();
    if args.continue_latest {
        tern_args.push(OsString::from("--continue"));
    } else if let Some(resume) = args.resume.as_deref() {
        if resume.is_empty() {
            tern_args.push(OsString::from("--sessions"));
        } else {
            tern_args.push(OsString::from("--resume"));
            let resolved = resolve_resume(resume).unwrap_or_else(|| resume.to_owned());
            tern_args.push(OsString::from(resolved));
        }
    }

    if let Some(model) = args.model.as_deref() {
        tern_args.push(OsString::from("--model"));
        tern_args.push(OsString::from(model));
    }

    if let Some(mode) = args.mode.as_deref() {
        if matches!(mode, "default" | "ask-commands" | "auto") {
            tern_args.push(OsString::from("--mode"));
            tern_args.push(OsString::from(mode));
        } else if mode != "rpc" {
            unforwarded.push(format!("--mode {mode} (unsupported ACP mode)"));
        }
    }

    if let Some(dir) = args.remote_working_dir.as_deref() {
        unforwarded.push(format!("--remote-working-dir {dir} (not applicable in Tern ACP chat)"));
    }
    if args.trace {
        unforwarded.push("--trace (CLI-only flag)".to_owned());
    }

    let payload = AcpLaunchPayload {
        model_preset: args.launch.model_preset.clone(),
        model: args.model.clone(),
        plan: args.plan && !has_session_selector,
        goal: if has_session_selector { None } else { args.goal.clone() },
        goal_budget: if has_session_selector { None } else { args.goal_budget },
        language: args.language.map(|v| v.as_str().to_owned()),
        timezone: args.timezone.map(|v| v.as_str().to_owned()),
        provider: (args.provider != ProviderChoice::Auto).then(|| args.provider.as_arg_value()),
        provider_profile: args.provider_profile.clone(),
        tool_profile: args.tool_profile.clone(),
        tools: args.tools.clone(),
        disabled_tools: args.disabled_tools.clone(),
        disable_base_tools: args.disable_base_tools,
        mcp_tools: args.mcp_tools.clone(),
        mcp_tools_token_threshold: args.mcp_tools_token_threshold,
        trust_workspace: args.trust_workspace,
        roles: args.launch.role.clone(),
        prewalk: args.launch.prewalk.clone(),
        no_prewalk: args.launch.no_prewalk,
        no_context_files: args.launch.no_context_files,
        no_rules: args.launch.no_rules,
        rules: args.launch.rules.clone(),
        no_skills: args.launch.no_skills,
        skills: args.launch.skills.clone(),
        unforwarded,
    };

    TernLaunchPlan {
        cwd: None,
        tern_args,
        socket: args.socket.as_deref().map(OsString::from),
        isolated_profile: None,
        extra_env: Vec::new(),
        payload,
    }
}

pub(super) fn is_registered_subcommand(token: &str) -> bool {
    if token == "help" {
        return true;
    }
    let cmd = Args::command();
    cmd.get_subcommands()
        .any(|sub| sub.get_name() == token || sub.get_all_aliases().any(|alias| alias == token))
}

fn is_known_value_root_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--provider"
            | "-p"
            | "--cwd"
            | "-C"
            | "--remote-working-dir"
            | "--add-dir"
            | "--ssh"
            | "--ssh-binary"
            | "--ssh-server-socket"
            | "--goal"
            | "--goal-budget"
            | "--socket"
            | "--isolated-profile"
            | "--model"
            | "-m"
            | "--provider-profile"
            | "--tool-profile"
            | "--language"
            | "--timezone"
            | "--tz"
            | "--mode"
            | "--tools"
            | "--disabled-tools"
            | "--mcp-tools"
            | "--mcp-tools-token-threshold"
            | "--role"
            | "--model-preset"
            | "--prewalk"
            | "--rules"
            | "--skills"
            | "--effort"
            | "--thinking"
            | "--session"
            | "--config"
            | "--motion"
            | "--spinner-interval"
            | "--max-fps"
    )
}

fn is_known_bool_root_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--no-update"
            | "--auto-update"
            | "--trace"
            | "--quiet"
            | "--continue"
            | "--plan"
            | "--no-selfdev"
            | "--show-profile"
            | "--disable-base-tools"
            | "--trust-workspace"
            | "--no-prewalk"
            | "--no-context-files"
            | "--no-rules"
            | "--no-skills"
            | "--hide-thinking"
            | "--no-title"
            | "--help"
            | "-h"
            | "--version"
            | "-V"
    )
}

pub(super) fn targets_subcommand(raw_args: &[OsString], is_subcommand: impl Fn(&str) -> bool) -> bool {
    let mut iter = raw_args.iter().peekable();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            return false;
        };
        if text == "--" {
            return false;
        }
        if !text.starts_with('-') || text == "-" {
            return is_subcommand(text);
        }
        let (flag, inline) = match text.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (text, None),
        };
        if inline.is_some() {
            continue;
        }
        if flag == "--prompt" {
            if iter.peek().is_some() {
                iter.next();
            }
            continue;
        }
        if flag == "--resume" {
            if let Some(next) = iter.peek()
                && !next.to_string_lossy().starts_with('-')
            {
                if next.to_str().is_some_and(&is_subcommand) {
                    return true;
                }
                iter.next();
            }
            continue;
        }
        if is_known_value_root_flag(flag) {
            if iter.peek().is_some_and(|next| !next.to_string_lossy().starts_with('-')) {
                iter.next();
            }
            continue;
        }
        if is_known_bool_root_flag(flag) {
            continue;
        }
        if let Some(next) = iter.peek()
            && !next.to_string_lossy().starts_with('-')
        {
            if next.to_str().is_some_and(&is_subcommand) {
                return true;
            }
            iter.next();
        }
    }
    false
}

fn resolve_isolated_profile_conflict(plan: &mut TernLaunchPlan) {
    if plan.isolated_profile.is_some()
        && let Some(socket) = plan.socket.take()
    {
        plan.payload.unforwarded.push(format!(
            "--socket {} (conflicts with --isolated-profile)",
            socket.to_string_lossy()
        ));
    }
}

fn resolve_resume_in_plan(plan: &mut TernLaunchPlan, resolve_resume: impl Fn(&str) -> Option<String>) {
    let mut iter = plan.tern_args.iter_mut();
    while let Some(arg) = iter.next() {
        if arg == "--resume" {
            if let Some(value) = iter.next()
                && let Some(id) = value.to_str()
                && let Some(resolved) = resolve_resume(id)
            {
                *value = OsString::from(resolved);
            }
            break;
        }
        if matches!(
            arg.to_str(),
            Some("--add-dir" | "--model" | "--effort" | "--mode" | "--prompt")
        ) {
            iter.next();
        }
    }
}

pub(super) fn plan_raw_handoff(
    raw_args: &[OsString],
    is_subcommand: impl Fn(&str) -> bool,
    resolve_resume: impl Fn(&str) -> Option<String>,
) -> Option<TernLaunchPlan> {
    if targets_subcommand(raw_args, is_subcommand) {
        return None;
    }
    let mut plan = match settings::launch_args::parse_launch_args(raw_args.iter().cloned(), LaunchMode::Cli, |_| None) {
        ParseOutcome::Handoff(plan) => *plan,
        ParseOutcome::Bypass => return None,
    };
    resolve_isolated_profile_conflict(&mut plan);
    if plan.isolated_profile.is_none() {
        resolve_resume_in_plan(&mut plan, resolve_resume);
    }
    Some(plan)
}

fn resolve_resume_id_opt(id: &str) -> Option<String> {
    let Ok(full) = super::dispatch::try_resolve_resume_id(id) else {
        return None;
    };
    Some(full)
}

fn prepare_isolated_profile_env(name: &str) -> anyhow::Result<Vec<(String, OsString)>> {
    let profile = super::launch_profile::select(name)?;
    std::fs::create_dir_all(&profile.home)?;
    std::fs::create_dir_all(&profile.runtime_dir)?;
    horon_agent_platform::set_permissions_private_dir(&profile.runtime_dir)?;
    Ok(vec![
        ("HORON_HOME".to_owned(), profile.home.into_os_string()),
        (
            "HORON_AGENT_RUNTIME_DIR".to_owned(),
            profile.runtime_dir.clone().into_os_string(),
        ),
        (
            "HORON_AGENT_SOCKET".to_owned(),
            profile.runtime_dir.join("horon-agent.sock").into_os_string(),
        ),
        (
            "HORON_AGENT_API_SOCKET".to_owned(),
            profile.runtime_dir.join("horon-agent-api.sock").into_os_string(),
        ),
        (
            super::launch_profile::PROFILE_ENV.to_owned(),
            OsString::from(profile.name),
        ),
    ])
}

fn invoked_command_dir(registered_cmd: &str, argv0: Option<&Path>, current_exe: Option<&Path>) -> Option<PathBuf> {
    if !settings::is_bare_command(registered_cmd) {
        return None;
    }
    let want_stem = match settings::executable_stem(registered_cmd).as_str() {
        "sh" => "horon".to_owned(),
        other => other.to_owned(),
    };
    for candidate in [argv0, current_exe].into_iter().flatten() {
        let Some(name) = candidate.file_name().and_then(OsStr::to_str) else {
            continue;
        };
        if settings::executable_stem(name) != want_stem {
            continue;
        }
        if let Some(parent) = candidate.parent().filter(|dir| dir.is_absolute())
            && candidate.is_file()
        {
            return Some(parent.to_path_buf());
        }
    }
    None
}

fn launch_plan_in_tern(
    tern_exe: &Path,
    config_dir: &Path,
    plan: &TernLaunchPlan,
    run_first_launch_setup: bool,
) -> Option<i32> {
    if run_first_launch_setup {
        super::startup::setup::maybe_run_on_first_launch();
    }

    let path_env = env::var_os("PATH");
    let argv0 = env::args_os().next().map(PathBuf::from);
    let current_exe = match env::current_exe() {
        Ok(exe) => Some(exe),
        Err(error) => {
            crate::logging::info(&format!("tern handoff: cannot resolve current_exe: {error}"));
            None
        }
    };
    let invoked_exe = argv0
        .as_deref()
        .filter(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| matches!(settings::executable_stem(name).as_str(), "horon" | "hrn"))
        })
        .or(current_exe.as_deref());
    let fallback_exe = current_exe
        .as_deref()
        .filter(|path| path.is_file())
        .map(Path::to_path_buf)
        .or_else(installed_launcher_path);
    let preferred_cmd = settings::select_registered_command(fallback_exe.as_deref(), invoked_exe, path_env.as_deref())?;

    let registration = match settings::register_horon(config_dir, &preferred_cmd, true, path_env.as_deref()) {
        Ok(outcome) => outcome,
        Err(error) => {
            crate::logging::warn(&format!(
                "tern handoff: could not update Tern settings.json ({:?}); falling back to TUI",
                error.kind()
            ));
            return None;
        }
    };
    let registered_cmd = registration.command()?;
    if registration.wrote_file() {
        settings::reload_tern_config_best_effort(tern_exe);
    }

    let prepend_dir = invoked_command_dir(registered_cmd, argv0.as_deref(), current_exe.as_deref());
    let env_overrides = plan.env_overrides();
    settings::run_tern_acp_with_env(
        tern_exe,
        &plan.tern_args,
        plan.cwd.as_deref(),
        prepend_dir.as_deref(),
        &env_overrides,
    )
}

/// Hand an eligible bare `horon` launch inside Tern straight to `tern acp horon`.
///
/// Returns `Some(exit_code)` once Tern has owned the session, or `None` when
/// Tern is absent, opted out, conflicted, or failed before opening TSP so the
/// normal `horon-tui` / headless path takes over cleanly.
pub(super) fn maybe_handoff(args: &Args) -> Option<i32> {
    if !is_eligible_args(args) || !settings::should_handoff_for_process() {
        return None;
    }
    let tern_exe = settings::resolve_tern_binary_from_env()?;
    let config_dir = tern_config_dir()?;
    if settings::is_opted_out_in_settings(&config_dir) {
        return None;
    }
    let plan = build_launch_plan(args, resolve_resume_id_opt);
    let run_setup = args.resume.is_none() && args.goal.is_none();
    launch_plan_in_tern(&tern_exe, &config_dir, &plan, run_setup)
}

/// Hand an interactive `horon` invocation that failed clap parsing (or carried
/// empty `=` flag values) to `tern acp horon` when running inside Tern, unless
/// it targets a registered subcommand or an explicit CLI bypass flag.
pub(super) fn maybe_handoff_raw(raw_args: &[OsString]) -> Option<i32> {
    if !settings::should_handoff_for_process() {
        return None;
    }
    let mut plan = plan_raw_handoff(raw_args, is_registered_subcommand, |_| None)?;
    let tern_exe = settings::resolve_tern_binary_from_env()?;
    let config_dir = tern_config_dir()?;
    if settings::is_opted_out_in_settings(&config_dir) {
        return None;
    }
    if let Err(err) = crate::config::Config::check_managed() {
        eprintln!("{err:#}");
        return Some(1);
    }
    let has_isolated_profile = plan.isolated_profile.is_some();
    if let Some(name) = plan.isolated_profile.take() {
        match prepare_isolated_profile_env(&name) {
            Ok(vars) => plan.extra_env.extend(vars),
            Err(err) => plan
                .payload
                .unforwarded
                .push(format!("--isolated-profile {name} ({err})")),
        }
    }
    if !has_isolated_profile {
        resolve_resume_in_plan(&mut plan, resolve_resume_id_opt);
    }
    if let Some(dir) = plan.cwd.as_ref()
        && !dir.is_dir()
    {
        plan.payload
            .unforwarded
            .push(format!("--cwd {} (directory not found)", dir.display()));
        plan.cwd = None;
    }
    launch_plan_in_tern(&tern_exe, &config_dir, &plan, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::{Value, json};

    fn launch_json(plan: &TernLaunchPlan) -> Value {
        let env = plan.env_overrides();
        let (_, raw) = env
            .iter()
            .find(|(key, _)| key == settings::launch_args::ACP_LAUNCH_ENV)
            .expect("expected HORON_AGENT_ACP_LAUNCH_JSON override");
        serde_json::from_str(raw.to_str().expect("utf-8 JSON")).expect("valid JSON")
    }

    fn plan_raw(args: &[&str]) -> Option<TernLaunchPlan> {
        let raw: Vec<OsString> = args.iter().map(OsString::from).collect();
        plan_raw_handoff(&raw, is_registered_subcommand, |id| Some(format!("full-{id}")))
    }

    #[test]
    fn interactive_args_translate_to_tern_launch_plan_and_env_overrides() {
        let bare = Args::try_parse_from([
            "horon",
            "--add-dir",
            "/tmp/a",
            "--continue",
            "-m",
            "gpt-5",
            "--mode",
            "auto",
        ])
        .expect("parse");
        assert!(is_eligible_args(&bare));
        let bare_plan = build_launch_plan(&bare, |_| None);
        assert_eq!(bare_plan.cwd, None);
        assert_eq!(
            bare_plan.tern_args,
            vec![
                OsString::from("--add-dir"),
                OsString::from("/tmp/a"),
                OsString::from("--continue"),
                OsString::from("--model"),
                OsString::from("gpt-5"),
                OsString::from("--mode"),
                OsString::from("auto"),
            ]
        );
        assert_eq!(launch_json(&bare_plan), json!({"model": "gpt-5"}));

        let sessions = Args::try_parse_from(["horon", "--resume"]).expect("parse");
        assert!(is_eligible_args(&sessions));
        let sessions_plan = build_launch_plan(&sessions, |_| None);
        assert_eq!(sessions_plan.tern_args, vec![OsString::from("--sessions")]);
        assert!(sessions_plan.env_overrides().is_empty());

        let resume_id = Args::try_parse_from(["horon", "--resume", "abc"]).expect("parse");
        assert!(is_eligible_args(&resume_id));
        assert_eq!(
            build_launch_plan(&resume_id, |id| Some(format!("full-{id}"))).tern_args,
            vec![OsString::from("--resume"), OsString::from("full-abc")]
        );

        for preset_argv in [
            &["horon", "--model-preset", "astra-high"][..],
            &["horon", "--model-preset=astra-high"][..],
        ] {
            let parsed = Args::try_parse_from(preset_argv).expect("parse preset");
            assert!(is_eligible_args(&parsed));
            let plan = build_launch_plan(&parsed, |_| None);
            assert!(plan.tern_args.is_empty());
            assert_eq!(launch_json(&plan), json!({"model_preset": "astra-high"}));
        }

        let full = Args::try_parse_from([
            "horon",
            "--plan",
            "--goal",
            "ship",
            "--goal-budget",
            "50000",
            "--language",
            "ko",
            "--timezone",
            "Asia/Seoul",
            "--provider",
            "openai-compatible",
            "--provider-profile",
            "work",
            "--tool-profile",
            "full",
            "--tools",
            "bash,read",
            "--disabled-tools",
            "webfetch",
            "--disable-base-tools",
            "--mcp-tools",
            "deferred",
            "--mcp-tools-token-threshold",
            "4096",
            "--trust-workspace",
            "--role",
            "plan=o3",
            "--prewalk",
            "role:aux",
            "--no-prewalk",
            "--no-context-files",
            "--no-rules",
            "--rules",
            "rust*",
            "--no-skills",
            "--skills",
            "git*",
            "--socket",
            "/tmp/h.sock",
            "--remote-working-dir",
            "/srv/app",
            "--mode",
            "weird",
            "--trace",
        ])
        .expect("parse full interactive args");
        assert!(is_eligible_args(&full));
        let full_plan = build_launch_plan(&full, |_| None);
        assert_eq!(full_plan.cwd, None);
        assert!(full_plan.tern_args.is_empty());
        assert_eq!(full_plan.socket, Some(OsString::from("/tmp/h.sock")));
        let env = full_plan.env_overrides();
        assert!(env.contains(&(
            settings::launch_args::SOCKET_ENV.to_owned(),
            OsString::from("/tmp/h.sock"),
        )));
        assert_eq!(
            launch_json(&full_plan),
            json!({
                "plan": true,
                "goal": "ship",
                "goal_budget": 50000,
                "language": "ko",
                "timezone": "Asia/Seoul",
                "provider": "openai-compatible",
                "provider_profile": "work",
                "tool_profile": "full",
                "tools": "bash,read",
                "disabled_tools": "webfetch",
                "disable_base_tools": true,
                "mcp_tools": "deferred",
                "mcp_tools_token_threshold": 4096,
                "trust_workspace": true,
                "roles": ["plan=o3"],
                "prewalk": "role:aux",
                "no_prewalk": true,
                "no_context_files": true,
                "no_rules": true,
                "rules": ["rust*"],
                "no_skills": true,
                "skills": ["git*"],
                "unforwarded": [
                    "--mode weird (unsupported ACP mode)",
                    "--remote-working-dir /srv/app (not applicable in Tern ACP chat)",
                    "--trace (CLI-only flag)",
                ],
            })
        );
    }

    #[test]
    fn invoked_command_dir_matches_argv0_symlink_and_bare_commands() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let shim_dir = tmp.path().join("shim");
        let build_dir = tmp.path().join("build");
        std::fs::create_dir_all(&shim_dir).expect("mkdir shim");
        std::fs::create_dir_all(&build_dir).expect("mkdir build");
        let shim_horon = shim_dir.join("horon");
        let real_agent = build_dir.join("horon-agent");
        std::fs::write(&shim_horon, b"#!/bin/sh\n").expect("write shim");
        std::fs::write(&real_agent, b"#!/bin/sh\n").expect("write agent");

        // When argv[0] is `/shim/horon` and current_exe resolved to `/build/horon-agent`,
        // bare `"horon"` and plugin `"sh"` both resolve to `/shim`.
        assert_eq!(
            invoked_command_dir("horon", Some(&shim_horon), Some(&real_agent)),
            Some(shim_dir.clone())
        );
        assert_eq!(
            invoked_command_dir("sh", Some(&shim_horon), Some(&real_agent)),
            Some(shim_dir)
        );
        // Bare `"horon-agent"` resolves to `/build`.
        assert_eq!(
            invoked_command_dir("horon-agent", Some(&shim_horon), Some(&real_agent)),
            Some(build_dir)
        );
        // Absolute registered command needs no PATH prepend.
        assert_eq!(
            invoked_command_dir("/usr/local/bin/horon", Some(&shim_horon), Some(&real_agent)),
            None
        );
    }

    #[test]
    fn non_interactive_subcommands_and_modes_are_ineligible_for_tern_handoff() {
        for argv in [
            &["horon", "--mode", "rpc"][..],
            &["horon", "--ssh", "devbox"][..],
            &["horon", "--show-profile"][..],
            &["horon", "run", "hello"][..],
            &["horon", "acp"][..],
            &["horon", "serve"][..],
            &["horon", "mcp", "list"][..],
            &["horon", "config", "show"][..],
        ] {
            let parsed = Args::try_parse_from(argv).expect("parse");
            assert!(!is_eligible_args(&parsed), "expected ineligible: {argv:?}");
        }
    }

    #[test]
    fn raw_handoff_translates_interactive_flags_prompts_missing_values_and_isolated_profile() {
        for argv in [
            &["--model-preset", "astra-high"][..],
            &["--model-preset=astra-high"][..],
        ] {
            let plan = plan_raw(argv).expect("model-preset hands off");
            assert!(plan.tern_args.is_empty());
            assert_eq!(launch_json(&plan), json!({"model_preset": "astra-high"}));
        }

        let prompt = plan_raw(&["--no-update", "hi"]).expect("bool flag + prompt");
        assert_eq!(prompt.tern_args, vec![OsString::from("--prompt"), OsString::from("hi")]);
        assert!(prompt.env_overrides().is_empty());

        let after_dd = plan_raw(&["--", "run", "--help"]).expect("double dash turns subcommand into prompt");
        assert_eq!(
            after_dd.tern_args,
            vec![OsString::from("--prompt"), OsString::from("run --help")]
        );

        let model_named_run = plan_raw(&["--model", "run"]).expect("model value matching subcommand");
        assert_eq!(
            model_named_run.tern_args,
            vec![OsString::from("--model"), OsString::from("run")]
        );
        assert_eq!(launch_json(&model_named_run), json!({"model": "run"}));

        let unknown_and_resume =
            plan_raw(&["--unknown-flag=1", "--foo", "bar", "--resume", "fox"]).expect("unknown flags and resume");
        assert_eq!(unknown_and_resume.isolated_profile, None);
        assert_eq!(
            unknown_and_resume.tern_args,
            vec![OsString::from("--resume"), OsString::from("full-fox")]
        );
        assert_eq!(
            launch_json(&unknown_and_resume),
            json!({"unforwarded": ["--unknown-flag=1", "--foo bar"]})
        );

        // --isolated-profile skips default-home resume resolution in either argument order.
        for argv in [
            &["--isolated-profile", "work", "--resume", "fox"][..],
            &["--resume", "fox", "--isolated-profile", "work"][..],
        ] {
            let raw: Vec<OsString> = argv.iter().map(OsString::from).collect();
            let plan = plan_raw_handoff(&raw, is_registered_subcommand, |_| {
                panic!("must not resolve resume against default home under --isolated-profile")
            })
            .expect("isolated profile with resume hands off");
            assert_eq!(plan.isolated_profile.as_deref(), Some("work"));
            assert_eq!(plan.tern_args, vec![OsString::from("--resume"), OsString::from("fox")]);
        }

        // --isolated-profile + --socket drops --socket and records the conflict notice.
        let profile_socket_conflict =
            plan_raw(&["--isolated-profile", "work", "--socket", "/tmp/other.sock"]).expect("conflict hands off");
        assert_eq!(profile_socket_conflict.isolated_profile.as_deref(), Some("work"));
        assert_eq!(profile_socket_conflict.socket, None);
        assert!(
            !profile_socket_conflict
                .env_overrides()
                .iter()
                .any(|(key, _)| key == settings::launch_args::SOCKET_ENV)
        );
        assert_eq!(
            launch_json(&profile_socket_conflict),
            json!({"unforwarded": ["--socket /tmp/other.sock (conflicts with --isolated-profile)"]})
        );

        let empty_and_missing = plan_raw(&[
            "--cwd=",
            "--add-dir=",
            "--model=",
            "--model-preset=",
            "--isolated-profile=",
            "--remote-working-dir=",
            "--add-dir",
            "--plan",
            "--model-preset",
        ])
        .expect("empty equals and missing split values");
        assert_eq!(empty_and_missing.cwd, None);
        assert_eq!(empty_and_missing.isolated_profile, None);
        assert!(empty_and_missing.tern_args.is_empty());
        assert_eq!(
            launch_json(&empty_and_missing),
            json!({
                "plan": true,
                "unforwarded": [
                    "--cwd= (empty value)",
                    "--add-dir= (empty value)",
                    "--model= (empty value)",
                    "--model-preset= (empty value)",
                    "--isolated-profile= (empty value)",
                    "--remote-working-dir= (empty value)",
                    "--add-dir (missing value)",
                    "--model-preset (missing value)",
                ]
            })
        );
    }

    #[test]
    fn raw_handoff_never_hijacks_subcommands_or_cli_bypass_flags() {
        for argv in [
            &["run", "hello"][..],
            &["acp"][..],
            &["mcp", "add", "x"][..],
            &["sessions", "list"][..],
            &["help", "badsub"][..],
            &["--model-preset", "fast", "run", "hello"][..],
            &["--model", "", "run", "--bad", "hi"][..],
            &["--unknown", "run", "x"][..],
            &["--unknown", "val", "run", "x"][..],
            &["--resume", "run"][..],
            &["--resume", "fox", "run", "hello"][..],
            &["--resume", "fox", "--help"][..],
            &["--mode", "rpc"][..],
            &["--mode=rpc"][..],
            &["--ssh", "host"][..],
            &["--help"][..],
            &["-h"][..],
            &["--version"][..],
            &["-V"][..],
            &["--show-profile"][..],
        ] {
            let raw: Vec<OsString> = argv.iter().map(OsString::from).collect();
            let outcome = plan_raw_handoff(&raw, is_registered_subcommand, |_| {
                panic!("must not invoke resume resolver for bypassed/subcommand argv: {argv:?}")
            });
            assert_eq!(outcome, None, "must not hijack {argv:?}");
        }
    }
}

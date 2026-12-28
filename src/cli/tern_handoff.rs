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

use super::args::Args;
use super::provider_init::ProviderChoice;

#[path = "../../packages/tern-plugin/settings.rs"]
mod settings;

fn tern_config_dir() -> Option<PathBuf> {
    let env_dir = env::var_os("TERN_CONFIG_DIR");
    let os_default = horon_agent_platform::paths::user_config_dir(settings::tern_config_app_name());
    settings::resolve_config_dir(env_dir.as_deref(), os_default)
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
    let launcher = match crate::build::launcher_binary_path() {
        Ok(path) if path.is_file() => Some(path),
        _ => match env::current_exe() {
            Ok(path) if path.is_file() => Some(path),
            _ => None,
        },
    };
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

/// Whether `args` is a bare interactive launch whose flags can all be faithfully
/// represented by `tern acp horon`. Any unsupported flag falls through cleanly
/// to `horon-tui`.
pub(super) fn is_eligible_args(args: &Args) -> bool {
    args.command.is_none()
        && args.mode.is_none()
        && args.provider == ProviderChoice::Auto
        && args.provider_profile.is_none()
        && args.remote_working_dir.is_none()
        && args.ssh.is_none()
        && args.goal.is_none()
        && args.goal_budget.is_none()
        && !args.plan
        && args.socket.is_none()
        && args.tool_profile.is_none()
        && args.tools.is_none()
        && args.disabled_tools.is_none()
        && !args.disable_base_tools
        && args.language.is_none()
        && args.timezone.is_none()
        && !args.trust_workspace
        && args.mcp_tools.is_none()
        && args.mcp_tools_token_threshold.is_none()
        && args.launch.role.is_empty()
        && args.launch.model_preset.is_none()
        && !args.launch.no_prewalk
        && args.launch.prewalk.is_none()
        && !args.launch.no_context_files
        && !args.launch.no_rules
        && args.launch.rules.is_empty()
        && !args.launch.no_skills
        && args.launch.skills.is_empty()
}

fn build_tern_args(args: &Args, resolve_resume: impl Fn(&str) -> Option<String>) -> Vec<OsString> {
    let mut out = Vec::new();
    for dir in &args.add_dir {
        out.push(OsString::from("--add-dir"));
        out.push(OsString::from(dir));
    }
    if args.continue_latest {
        out.push(OsString::from("--continue"));
    } else if let Some(resume) = args.resume.as_deref() {
        if resume.is_empty() {
            out.push(OsString::from("--sessions"));
        } else {
            out.push(OsString::from("--resume"));
            let resolved = resolve_resume(resume).unwrap_or_else(|| resume.to_owned());
            out.push(OsString::from(resolved));
        }
    }
    if let Some(model) = args.model.as_deref() {
        out.push(OsString::from("--model"));
        out.push(OsString::from(model));
    }
    out
}

fn invoked_horon_dir(current_exe: Option<&Path>) -> Option<PathBuf> {
    let exe = current_exe?;
    let name = exe.file_name().and_then(OsStr::to_str)?;
    if settings::executable_stem(name) != "horon" {
        return None;
    }
    exe.parent().map(Path::to_path_buf)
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

    if args.resume.is_none() && args.goal.is_none() {
        super::startup::setup::maybe_run_on_first_launch();
    }

    let path_env = env::var_os("PATH");
    let current_exe = match env::current_exe() {
        Ok(exe) => Some(exe),
        Err(error) => {
            crate::logging::info(&format!("tern handoff: cannot resolve current_exe: {error}"));
            None
        }
    };
    let fallback_exe = current_exe
        .as_deref()
        .filter(|path| path.is_file())
        .map(Path::to_path_buf)
        .or_else(|| match crate::build::launcher_binary_path() {
            Ok(path) if path.is_file() => Some(path),
            _ => None,
        });
    let preferred_cmd =
        settings::select_registered_command(fallback_exe.as_deref(), current_exe.as_deref(), path_env.as_deref())?;

    let registration = match settings::register_horon(&config_dir, &preferred_cmd, true, path_env.as_deref()) {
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
        settings::reload_tern_config_best_effort(&tern_exe);
    }

    let prepend_dir = if registered_cmd == "horon" {
        invoked_horon_dir(current_exe.as_deref())
    } else {
        None
    };

    let extra_args = build_tern_args(args, |id| {
        let Ok(full) = super::dispatch::try_resolve_resume_id(id) else {
            return None;
        };
        Some(full)
    });
    settings::run_tern_acp(&tern_exe, &extra_args, None, prepend_dir.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn eligible_bare_flags_translate_to_tern_acp_args() {
        let bare = Args::try_parse_from(["horon", "--add-dir", "/tmp/a", "--continue", "-m", "gpt-5"]).expect("parse");
        assert!(is_eligible_args(&bare));
        assert_eq!(
            build_tern_args(&bare, |_| None),
            vec![
                OsString::from("--add-dir"),
                OsString::from("/tmp/a"),
                OsString::from("--continue"),
                OsString::from("--model"),
                OsString::from("gpt-5"),
            ]
        );

        let sessions = Args::try_parse_from(["horon", "--resume"]).expect("parse");
        assert!(is_eligible_args(&sessions));
        assert_eq!(build_tern_args(&sessions, |_| None), vec![OsString::from("--sessions")]);

        let resume_id = Args::try_parse_from(["horon", "--resume", "abc"]).expect("parse");
        assert!(is_eligible_args(&resume_id));
        assert_eq!(
            build_tern_args(&resume_id, |id| Some(format!("full-{id}"))),
            vec![OsString::from("--resume"), OsString::from("full-abc")]
        );
    }

    #[test]
    fn unsupported_flags_and_subcommands_fall_through_to_tui() {
        for argv in [
            &["horon", "--plan"][..],
            &["horon", "--provider", "openai-compatible"][..],
            &["horon", "--provider-profile", "work"][..],
            &["horon", "--tool-profile", "full"][..],
            &["horon", "--language", "ko"][..],
            &["horon", "--model-preset", "fast"][..],
            &["horon", "--socket", "/tmp/h.sock"][..],
            &["horon", "--mode", "rpc"][..],
            &["horon", "run", "hello"][..],
            &["horon", "acp"][..],
        ] {
            let parsed = Args::try_parse_from(argv).expect("parse");
            assert!(!is_eligible_args(&parsed), "expected ineligible: {argv:?}");
        }
    }
}

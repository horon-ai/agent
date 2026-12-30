//! Hand interactive `horon-tui` launches inside Tern directly to Tern's native
//! ACP chat surface before opening a second SDK session or entering the
//! alternate screen, with no Tern plugin required.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

#[allow(dead_code)] // Shared with `horon-agent`; not every helper is called by `horon-tui`.
#[path = "settings.rs"]
mod settings;

fn os_tern_config_dir() -> Option<PathBuf> {
    let app = settings::tern_config_app_name();
    match env::consts::OS {
        "macos" => env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| PathBuf::from(home).join("Library/Application Support").join(app)),
        "windows" => env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("USERPROFILE")
                    .filter(|v| !v.is_empty())
                    .map(|home| PathBuf::from(home).join("AppData/Roaming"))
            })
            .map(|base| base.join(app)),
        _ => env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|home| PathBuf::from(home).join(".config"))
            })
            .map(|base| base.join(app)),
    }
}

fn tern_config_dir() -> Option<PathBuf> {
    let env_dir = env::var_os("TERN_CONFIG_DIR");
    settings::resolve_config_dir(env_dir.as_deref(), os_tern_config_dir())
}

fn sibling_agent_in(dir: &Path) -> Option<PathBuf> {
    let suffix = env::consts::EXE_SUFFIX;
    for stem in ["horon", "horon-agent"] {
        let candidate = dir.join(format!("{stem}{suffix}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn locate_agent_binary(current_exe: Option<&Path>, path_env: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(exe) = current_exe {
        if let Some(found) = exe.parent().and_then(sibling_agent_in) {
            return Some(found);
        }
        if let Ok(real) = fs::canonicalize(exe)
            && let Some(found) = real.parent().and_then(sibling_agent_in)
        {
            return Some(found);
        }
    }
    let horon_home = env::var_os("HORON_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .or_else(|| env::var_os("USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".horon"))
        });
    if let Some(home) = horon_home {
        let suffix = env::consts::EXE_SUFFIX;
        for rel in [
            format!("bin/horon{suffix}"),
            format!("builds/current/horon-agent{suffix}"),
            format!("builds/stable/horon-agent{suffix}"),
        ] {
            let candidate = home.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    settings::find_on_path("horon", path_env).or_else(|| settings::find_on_path("horon-agent", path_env))
}

fn sibling_command_dir(current_exe: Option<&Path>, registered_cmd: &str) -> Option<PathBuf> {
    if !settings::is_bare_command(registered_cmd) {
        return None;
    }
    let dir = current_exe?.parent()?;
    let stem = match settings::executable_stem(registered_cmd).as_str() {
        "sh" => "horon".to_owned(),
        other => other.to_owned(),
    };
    let candidate = dir.join(format!("{stem}{}", env::consts::EXE_SUFFIX));
    candidate.is_file().then(|| dir.to_path_buf())
}

/// Parse `horon-tui` launch arguments into a `tern acp horon` launch plan.
/// Returns `None` only on explicit bypass flags (`--help`, `-h`, `--version`,
/// `-V`, `--gallery`, `--gallery=*`) so `horon-tui` handles them directly.
fn parse_tui_args<I>(args: I) -> Option<settings::launch_args::TernLaunchPlan>
where
    I: IntoIterator<Item = OsString>,
{
    match settings::launch_args::parse_launch_args(args, settings::launch_args::LaunchMode::Tui, |_| None) {
        settings::launch_args::ParseOutcome::Handoff(plan) => Some(*plan),
        settings::launch_args::ParseOutcome::Bypass => None,
    }
}

pub(crate) fn chat() -> Option<i32> {
    if !settings::should_handoff_for_process() {
        return None;
    }
    let plan = parse_tui_args(env::args_os().skip(1))?;
    let tern_exe = settings::resolve_tern_binary_from_env()?;
    let config_dir = tern_config_dir()?;
    if settings::is_opted_out_in_settings(&config_dir) {
        return None;
    }

    let path_env = env::var_os("PATH");
    let current_exe = env::current_exe().ok();
    let agent_fallback = locate_agent_binary(current_exe.as_deref(), path_env.as_deref());
    let preferred_cmd =
        settings::select_registered_command(agent_fallback.as_deref(), current_exe.as_deref(), path_env.as_deref())?;

    let registration = match settings::register_horon(&config_dir, &preferred_cmd, true, path_env.as_deref()) {
        Ok(outcome) => outcome,
        Err(_) => return None,
    };
    let registered_cmd = registration.command()?;
    if registration.wrote_file() {
        settings::reload_tern_config_best_effort(&tern_exe);
    }

    let prepend_dir = sibling_command_dir(current_exe.as_deref(), registered_cmd);
    let env_overrides = plan.env_overrides();

    settings::run_tern_acp_with_env(
        &tern_exe,
        &plan.tern_args,
        plan.cwd.as_deref(),
        prepend_dir.as_deref(),
        &env_overrides,
    )
}

#[cfg(test)]
mod tests {
    use super::settings::*;
    use super::*;
    use serde_json::{Value, json};
    use std::collections::HashMap;

    fn env_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OsString::from(v)))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn tern_env_detection_accepts_term_program_or_pane_and_honors_opt_outs() {
        assert!(should_handoff_env(
            true,
            true,
            env_lookup(&[("TERM_PROGRAM", "tern")]),
            || false
        ));
        assert!(should_handoff_env(
            true,
            true,
            env_lookup(&[("TERN_WINDOW_PANE", "2")]),
            || false
        ));
        assert!(should_handoff_env(
            true,
            true,
            env_lookup(&[("TERN_PANE", "123")]),
            || false
        ));
        assert!(!should_handoff_env(
            false,
            true,
            env_lookup(&[("TERM_PROGRAM", "tern")]),
            || false
        ));
        assert!(!should_handoff_env(
            true,
            true,
            env_lookup(&[("TERM_PROGRAM", "tern"), ("HORON_NO_TERN", "1")]),
            || false
        ));
        assert!(!should_handoff_env(
            true,
            true,
            env_lookup(&[("TERM_PROGRAM", "tern"), ("HORON_NO_TUI", "1")]),
            || false
        ));
        assert!(!should_handoff_env(
            true,
            true,
            env_lookup(&[("TERM_PROGRAM", "tern"), ("TERN_TSP", "0")]),
            || false
        ));
        assert!(!should_handoff_env(
            true,
            true,
            env_lookup(&[("TERM_PROGRAM", "tern"), ("HORON_AGENT_PROTOCOL_MODE", "acp")]),
            || false
        ));
        assert!(!should_handoff_env(
            true,
            true,
            env_lookup(&[("TERM_PROGRAM", "tern"), ("TMUX", "/tmp/tmux")]),
            || false
        ));
        assert!(should_handoff_env(
            true,
            true,
            env_lookup(&[("TERM_PROGRAM", "tern"), ("TMUX", "/tmp/tmux")]),
            || true
        ));
    }

    fn parse_tui(args: &[&str]) -> Option<settings::launch_args::TernLaunchPlan> {
        parse_tui_args(args.iter().map(OsString::from))
    }

    fn launch_json_from(plan: &settings::launch_args::TernLaunchPlan) -> Value {
        let overrides = plan.env_overrides();
        let (_, raw) = overrides
            .iter()
            .find(|(key, _)| key == settings::launch_args::ACP_LAUNCH_ENV)
            .expect("expected HORON_AGENT_ACP_LAUNCH_JSON override");
        serde_json::from_str(raw.to_str().expect("utf-8 launch JSON")).expect("valid launch JSON")
    }

    #[test]
    fn tui_args_standalone_and_core_tern_flags_translate_without_launch_payload() {
        let standalone = parse_tui(&[]).expect("standalone launch must hand off");
        assert_eq!(standalone.cwd, None);
        assert!(standalone.tern_args.is_empty());
        assert!(standalone.env_overrides().is_empty());

        let parsed = parse_tui(&[
            "--cwd=/tmp/proj",
            "--add-dir=/tmp/extra",
            "--add-dir",
            "/tmp/more",
            "--session=sess-1",
        ])
        .expect("core flags must hand off");
        assert_eq!(parsed.cwd, Some(PathBuf::from("/tmp/proj")));
        assert_eq!(
            parsed.tern_args,
            vec![
                OsString::from("--add-dir"),
                OsString::from("/tmp/extra"),
                OsString::from("--add-dir"),
                OsString::from("/tmp/more"),
                OsString::from("--resume"),
                OsString::from("sess-1"),
            ]
        );
        assert!(parsed.env_overrides().is_empty());

        let split_session = parse_tui(&["--cwd", "/tmp/other", "--session", "sess-2"]).expect("split session");
        assert_eq!(split_session.cwd, Some(PathBuf::from("/tmp/other")));
        assert_eq!(
            split_session.tern_args,
            vec![OsString::from("--resume"), OsString::from("sess-2")]
        );
        assert!(split_session.env_overrides().is_empty());

        let bare_resume = parse_tui(&["--resume"]).expect("bare resume");
        assert_eq!(bare_resume.tern_args, vec![OsString::from("--sessions")]);
        assert!(bare_resume.env_overrides().is_empty());

        let resume_split = parse_tui(&["--resume", "sess-3"]).expect("resume with split id");
        assert_eq!(
            resume_split.tern_args,
            vec![OsString::from("--resume"), OsString::from("sess-3")]
        );

        let resume_eq = parse_tui(&["--resume=sess-4"]).expect("resume with equals id");
        assert_eq!(
            resume_eq.tern_args,
            vec![OsString::from("--resume"), OsString::from("sess-4")]
        );
    }

    #[test]
    fn tui_args_model_preset_and_session_flags_populate_acp_launch_env() {
        for argv in [
            &["--model-preset", "astra-high"][..],
            &["--model-preset=astra-high"][..],
        ] {
            let plan = parse_tui(argv).expect("model-preset must hand off");
            assert_eq!(plan.cwd, None);
            assert!(plan.tern_args.is_empty());
            assert_eq!(plan.payload.model_preset.as_deref(), Some("astra-high"));
            assert_eq!(launch_json_from(&plan), json!({"model_preset": "astra-high"}));
        }

        let session_plan = parse_tui(&[
            "--plan",
            "--goal",
            "ship release",
            "--goal-budget=25000",
            "--language",
            "ko",
            "--tz",
            "Asia/Seoul",
            "--socket=/tmp/horon.sock",
            "-m",
            "gpt-5",
            "--thinking=high",
            "--mode",
            "auto",
            "--prompt",
            "start now",
        ])
        .expect("supported session flags must hand off");
        assert_eq!(
            session_plan.tern_args,
            vec![
                OsString::from("--model"),
                OsString::from("gpt-5"),
                OsString::from("--effort"),
                OsString::from("high"),
                OsString::from("--mode"),
                OsString::from("auto"),
                OsString::from("--prompt"),
                OsString::from("start now"),
            ]
        );
        let overrides = session_plan.env_overrides();
        assert!(overrides.contains(&(
            settings::launch_args::SOCKET_ENV.to_owned(),
            OsString::from("/tmp/horon.sock"),
        )));
        assert_eq!(
            launch_json_from(&session_plan),
            json!({
                "model": "gpt-5",
                "plan": true,
                "goal": "ship release",
                "goal_budget": 25000,
                "language": "ko",
                "timezone": "Asia/Seoul",
            })
        );

        let long_forms =
            parse_tui(&["--timezone=UTC", "--model=claude-sonnet", "--effort", "medium"]).expect("long flag forms");
        assert_eq!(
            long_forms.tern_args,
            vec![
                OsString::from("--model"),
                OsString::from("claude-sonnet"),
                OsString::from("--effort"),
                OsString::from("medium"),
            ]
        );
        assert_eq!(
            launch_json_from(&long_forms),
            json!({
                "model": "claude-sonnet",
                "timezone": "UTC",
            })
        );
    }

    #[test]
    fn tui_args_positional_prompts_and_double_dash_preserve_prompt_text() {
        let after_plan = parse_tui(&["--plan", "audit src"]).expect("bool flag + positional prompt");
        assert_eq!(
            after_plan.tern_args,
            vec![OsString::from("--prompt"), OsString::from("audit src")]
        );
        assert_eq!(launch_json_from(&after_plan), json!({"plan": true}));

        let after_tui_bool = parse_tui(&["--hide-thinking", "check"]).expect("tui bool flag + positional prompt");
        assert_eq!(
            after_tui_bool.tern_args,
            vec![OsString::from("--prompt"), OsString::from("check")]
        );
        assert_eq!(
            launch_json_from(&after_tui_bool),
            json!({"unforwarded": ["--hide-thinking (TUI-only display option)"]})
        );

        let after_double_dash =
            parse_tui(&["--", "--help", "--gallery", "fix bug"]).expect("double dash ends option parsing");
        assert_eq!(
            after_double_dash.tern_args,
            vec![OsString::from("--prompt"), OsString::from("--help --gallery fix bug")]
        );
        assert!(after_double_dash.env_overrides().is_empty());
    }

    #[test]
    fn tui_args_unforwarded_tui_unknown_missing_and_conflicting_flags_still_hand_off() {
        let tui_only = parse_tui(&[
            "--hide-thinking",
            "--no-title",
            "--motion",
            "reduced",
            "--config=/tmp/tui.toml",
            "--spinner-interval",
            "80",
            "--max-fps=30",
            "--remote-working-dir",
            "/srv/work",
            "--isolated-profile",
            "sandbox",
        ])
        .expect("tui-only and cli-only flags must hand off");
        assert!(tui_only.tern_args.is_empty());
        assert_eq!(tui_only.isolated_profile, None);
        assert_eq!(
            tui_only.payload.unforwarded,
            vec![
                "--hide-thinking (TUI-only display option)",
                "--no-title (TUI-only display option)",
                "--motion reduced (TUI-only display option)",
                "--config /tmp/tui.toml (TUI-only display option)",
                "--spinner-interval 80 (TUI-only display option)",
                "--max-fps 30 (TUI-only display option)",
                "--remote-working-dir /srv/work (not applicable in Tern ACP chat)",
                "--isolated-profile sandbox (only supported via horon CLI)",
            ]
        );
        assert_eq!(
            launch_json_from(&tui_only),
            json!({
                "unforwarded": [
                    "--hide-thinking (TUI-only display option)",
                    "--no-title (TUI-only display option)",
                    "--motion reduced (TUI-only display option)",
                    "--config /tmp/tui.toml (TUI-only display option)",
                    "--spinner-interval 80 (TUI-only display option)",
                    "--max-fps 30 (TUI-only display option)",
                    "--remote-working-dir /srv/work (not applicable in Tern ACP chat)",
                    "--isolated-profile sandbox (only supported via horon CLI)",
                ]
            })
        );

        let unknown = parse_tui(&["--foo", "--foo=bar", "--foo", "val", "-x"]).expect("unknown flags must hand off");
        assert!(unknown.tern_args.is_empty());
        assert_eq!(
            unknown.payload.unforwarded,
            vec!["--foo", "--foo=bar", "--foo val", "-x"]
        );
        assert_eq!(
            launch_json_from(&unknown),
            json!({"unforwarded": ["--foo", "--foo=bar", "--foo val", "-x"]})
        );

        let missing = parse_tui(&[
            "--model-preset=",
            "--cwd=",
            "--add-dir",
            "--plan",
            "--session",
            "--session=",
            "--model=",
            "--model-preset",
        ])
        .expect("missing/empty values must hand off and keep parsing");
        assert_eq!(missing.cwd, None);
        assert!(missing.tern_args.is_empty());
        assert!(missing.payload.plan);
        assert_eq!(missing.payload.model_preset, None);
        assert_eq!(missing.payload.model, None);
        assert_eq!(
            missing.payload.unforwarded,
            vec![
                "--model-preset= (empty value)",
                "--cwd= (empty value)",
                "--add-dir (missing value)",
                "--session (missing value)",
                "--session= (empty value)",
                "--model= (empty value)",
                "--model-preset (missing value)",
            ]
        );
        assert_eq!(
            launch_json_from(&missing),
            json!({
                "plan": true,
                "unforwarded": [
                    "--model-preset= (empty value)",
                    "--cwd= (empty value)",
                    "--add-dir (missing value)",
                    "--session (missing value)",
                    "--session= (empty value)",
                    "--model= (empty value)",
                    "--model-preset (missing value)",
                ]
            })
        );

        let resume_conflict = parse_tui(&["--resume", "--session=s1"]).expect("resume + session must hand off");
        assert_eq!(resume_conflict.tern_args, vec![OsString::from("--sessions")]);
        assert_eq!(
            resume_conflict.payload.unforwarded,
            vec!["--session=s1 (conflicting session selector)"]
        );

        let continue_conflict = parse_tui(&["--continue", "--resume"]).expect("continue + resume must hand off");
        assert_eq!(continue_conflict.tern_args, vec![OsString::from("--continue")]);
        assert_eq!(
            continue_conflict.payload.unforwarded,
            vec!["--resume (conflicting session selector)"]
        );
    }

    #[test]
    fn tui_args_bypass_only_on_explicit_help_version_and_gallery() {
        for argv in [
            &["--help"][..],
            &["-h"][..],
            &["--version"][..],
            &["-V"][..],
            &["--gallery"][..],
            &["--gallery=welcome"][..],
            &["--model-preset", "astra-high", "--help"][..],
        ] {
            assert_eq!(parse_tui(argv), None, "expected bypass for {argv:?}");
        }
    }

    #[test]
    fn settings_registration_creates_preserves_repairs_and_never_overwrites_conflict() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cfg_dir = tmp.path().join("tern");
        let bin_dir = tmp.path().join("bin");
        fs::create_dir_all(&bin_dir).expect("mkdir bin");
        let horon_bin = bin_dir.join("horon");
        fs::write(&horon_bin, b"#!/bin/sh\n").expect("write horon");
        let path_env = OsString::from(bin_dir.as_os_str());

        // Fresh directory + missing settings.json creates entry atomically.
        let added = register_horon(&cfg_dir, "horon", true, Some(&path_env)).expect("add");
        assert_eq!(added, Registration::Added("horon".to_owned()));
        let saved: Value =
            serde_json::from_slice(&fs::read(cfg_dir.join("settings.json")).expect("read")).expect("json");
        assert_eq!(
            saved["agents"]["custom"][0],
            json!({"id": "horon", "name": "Horon", "command": "horon", "args": ["acp"]})
        );

        // Existing valid Horon entry preserves custom name and env.
        fs::write(
            cfg_dir.join("settings.json"),
            serde_json::to_vec_pretty(&json!({
                "theme": "dark",
                "agents": {
                    "custom": [{
                        "id": "horon",
                        "name": "My Horon",
                        "command": "horon",
                        "args": ["acp"],
                        "env": {"FOO": "bar"}
                    }]
                }
            }))
            .expect("serialize"),
        )
        .expect("write custom");
        let preserved = register_horon(&cfg_dir, "/other/horon-agent", true, Some(&path_env)).expect("preserve");
        assert_eq!(preserved, Registration::Preserved("horon".to_owned()));

        // Dangling horon-agent target preserves custom name, env, and extra ACP args on repair.
        fs::write(
            cfg_dir.join("settings.json"),
            serde_json::to_vec_pretty(&json!({
                "agents": {
                    "custom": [{
                        "id": "horon",
                        "name": "My Horon",
                        "command": "/nonexistent/deleted/horon-agent",
                        "args": ["acp", "--provider-profile", "work"],
                        "env": {"FOO": "bar"}
                    }]
                }
            }))
            .expect("serialize"),
        )
        .expect("write dangling");
        let repaired = register_horon(&cfg_dir, "horon", true, Some(&path_env)).expect("repair");
        assert_eq!(repaired, Registration::Updated("horon".to_owned()));
        let after_repair: Value =
            serde_json::from_slice(&fs::read(cfg_dir.join("settings.json")).expect("read")).expect("json");
        assert_eq!(after_repair["agents"]["custom"][0]["name"], "My Horon");
        assert_eq!(after_repair["agents"]["custom"][0]["env"]["FOO"], "bar");
        assert_eq!(after_repair["agents"]["custom"][0]["command"], "horon");
        assert_eq!(
            after_repair["agents"]["custom"][0]["args"],
            json!(["acp", "--provider-profile", "work"])
        );

        // Dangling legacy plugin script resets args to ["acp"] while preserving name and env.
        fs::write(
            cfg_dir.join("settings.json"),
            serde_json::to_vec_pretty(&json!({
                "agents": {
                    "custom": [{
                        "id": "horon",
                        "name": "Plugin Horon",
                        "command": "sh",
                        "args": ["/nonexistent/plugins/horon/acp.sh"],
                        "env": {"KEEP": "1"}
                    }]
                }
            }))
            .expect("serialize"),
        )
        .expect("write dangling plugin");
        let repaired_plugin = register_horon(&cfg_dir, "horon", true, Some(&path_env)).expect("repair plugin");
        assert_eq!(repaired_plugin, Registration::Updated("horon".to_owned()));
        let after_plugin: Value =
            serde_json::from_slice(&fs::read(cfg_dir.join("settings.json")).expect("read")).expect("json");
        assert_eq!(after_plugin["agents"]["custom"][0]["name"], "Plugin Horon");
        assert_eq!(after_plugin["agents"]["custom"][0]["env"]["KEEP"], "1");
        assert_eq!(after_plugin["agents"]["custom"][0]["args"], json!(["acp"]));

        // `hrn acp` is recognized as Horon (never treated as a foreign conflict).
        let hrn_bin = bin_dir.join("hrn");
        fs::write(&hrn_bin, b"#!/bin/sh\n").expect("write hrn");
        fs::write(
            cfg_dir.join("settings.json"),
            b"\xef\xbb\xbf{\"agents\":{\"custom\":[{\"id\":\"horon\",\"name\":\"Horon\",\"command\":\"hrn\",\"args\":[\"acp\"]}]}}\n",
        )
        .expect("write bom hrn");
        let preserved_hrn = register_horon(&cfg_dir, "horon", true, Some(&path_env)).expect("hrn preserve");
        assert_eq!(preserved_hrn, Registration::Preserved("hrn".to_owned()));

        // Unrelated custom agent owning id "horon" returns Conflict without modifying file.
        let foreign = serde_json::to_vec_pretty(&json!({
            "agents": {
                "custom": [{
                    "id": "horon",
                    "name": "Custom Bot",
                    "command": "/usr/local/bin/my-bot",
                    "args": ["--serve"]
                }]
            }
        }))
        .expect("serialize");
        fs::write(cfg_dir.join("settings.json"), &foreign).expect("write foreign");
        let conflict = register_horon(&cfg_dir, "horon", true, Some(&path_env)).expect("conflict");
        assert_eq!(conflict, Registration::Conflict);
        assert_eq!(fs::read(cfg_dir.join("settings.json")).expect("read"), foreign);
    }

    #[test]
    fn settings_opt_outs_respect_native_surfaces_auto_acp_keep_tui_and_bom() {
        assert!(!is_opted_out_value(&json!({})));
        assert!(is_opted_out_value(&json!({"native_surfaces": false})));
        assert!(!is_opted_out_value(&json!({"native_surfaces": true})));
        assert!(is_opted_out_value(&json!({"agents": {"auto_acp": false}})));
        assert!(!is_opted_out_value(&json!({"agents": {"auto_acp": true}})));
        assert!(is_opted_out_value(
            &json!({"agents": {"keep_tui": ["claude", "horon"]}})
        ));
        assert!(!is_opted_out_value(&json!({"agents": {"keep_tui": ["claude"]}})));

        let tmp = tempfile::tempdir().expect("tempdir");
        fs::write(
            tmp.path().join("settings.json"),
            b"\xef\xbb\xbf{\"agents\":{\"auto_acp\":false}}\n",
        )
        .expect("write bom opt-out");
        assert!(is_opted_out_in_settings(tmp.path()));
    }

    #[test]
    fn select_command_keeps_bare_horon_for_wrappers_and_managed_layouts() {
        if env::consts::OS == "windows" {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let path_dir = tmp.path().join("shim");
        let managed_dir = tmp.path().join(".local").join("bin");
        let custom_dir = tmp.path().join("target").join("debug");
        for dir in [&path_dir, &managed_dir, &custom_dir] {
            fs::create_dir_all(dir).expect("mkdir");
        }
        let shim_horon = path_dir.join("horon");
        let managed_agent = managed_dir.join("horon-agent");
        let custom_agent = custom_dir.join("horon-agent");
        for file in [&shim_horon, &managed_agent, &custom_agent] {
            fs::write(file, b"#!/bin/sh\n").expect("write bin");
        }
        let path_env = OsString::from(path_dir.as_os_str());

        // Wrapper shim named `horon` launching an internal `horon-agent` stays bare `"horon"`.
        assert_eq!(
            select_registered_command(Some(&custom_agent), Some(&shim_horon), Some(&path_env)),
            Some("horon".to_owned())
        );
        // Managed `.local/bin/horon-agent` stays bare `"horon"` when `horon` is on PATH.
        assert_eq!(
            select_registered_command(Some(&managed_agent), Some(&managed_agent), Some(&path_env)),
            Some("horon".to_owned())
        );
        // Standalone `target/debug/horon-agent` invoked directly registers its absolute path.
        assert_eq!(
            select_registered_command(Some(&custom_agent), Some(&custom_agent), Some(&path_env)),
            Some(custom_agent.display().to_string())
        );
    }
}

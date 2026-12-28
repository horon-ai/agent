//! Hand interactive `horon-tui` launches inside Tern directly to Tern's native
//! ACP chat surface before opening a second SDK session or entering the
//! alternate screen, with no Tern plugin required.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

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

fn sibling_horon_dir(current_exe: Option<&Path>) -> Option<PathBuf> {
    let dir = current_exe?.parent()?;
    let candidate = dir.join(format!("horon{}", env::consts::EXE_SUFFIX));
    candidate.is_file().then(|| dir.to_path_buf())
}

/// Parse eligible `horon-tui` flags into `(optional cwd, tern acp horon args)`.
/// Supports both `--flag value` and `--flag=value` forms; returns `None` if any
/// unsupported flag or malformed value is encountered so `horon-tui` handles it.
fn parse_tui_args<I>(args: I) -> Option<(Option<PathBuf>, Vec<OsString>)>
where
    I: IntoIterator<Item = OsString>,
{
    let mut iter = args.into_iter();
    let mut cwd: Option<PathBuf> = None;
    let mut extra: Vec<OsString> = Vec::new();
    let mut has_session_selector = false;

    while let Some(arg) = iter.next() {
        let text = arg.to_str()?;
        if let Some((flag, value)) = text.split_once('=') {
            if value.is_empty() {
                return None;
            }
            match flag {
                "--cwd" => cwd = Some(PathBuf::from(value)),
                "--add-dir" => {
                    extra.push(OsString::from("--add-dir"));
                    extra.push(OsString::from(value));
                }
                "--session" if !has_session_selector => {
                    has_session_selector = true;
                    extra.push(OsString::from("--resume"));
                    extra.push(OsString::from(value));
                }
                _ => return None,
            }
            continue;
        }
        match text {
            "--cwd" => {
                let value = iter.next()?;
                if value.is_empty() {
                    return None;
                }
                cwd = Some(PathBuf::from(value));
            }
            "--add-dir" => {
                let value = iter.next()?;
                if value.is_empty() {
                    return None;
                }
                extra.push(OsString::from("--add-dir"));
                extra.push(value);
            }
            "--resume" if !has_session_selector => {
                has_session_selector = true;
                extra.push(OsString::from("--sessions"));
            }
            "--session" if !has_session_selector => {
                let value = iter.next()?;
                if value.is_empty() {
                    return None;
                }
                has_session_selector = true;
                extra.push(OsString::from("--resume"));
                extra.push(value);
            }
            _ => return None,
        }
    }

    Some((cwd, extra))
}

pub(crate) fn chat() -> Option<i32> {
    if !settings::should_handoff_for_process() {
        return None;
    }
    let (cwd, extra_args) = parse_tui_args(env::args_os().skip(1))?;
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

    let prepend_dir = if registered_cmd == "horon" {
        sibling_horon_dir(current_exe.as_deref())
    } else {
        None
    };

    settings::run_tern_acp(&tern_exe, &extra_args, cwd.as_deref(), prepend_dir.as_deref())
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

    #[test]
    fn tui_arg_parser_translates_both_split_and_equals_forms_and_rejects_unknown() {
        let parsed = parse_tui_args(
            [
                "--cwd=/tmp/proj",
                "--add-dir=/tmp/extra",
                "--add-dir",
                "/tmp/more",
                "--session=sess-1",
            ]
            .into_iter()
            .map(OsString::from),
        )
        .expect("eligible args must parse");
        assert_eq!(parsed.0, Some(PathBuf::from("/tmp/proj")));
        assert_eq!(
            parsed.1,
            vec![
                OsString::from("--add-dir"),
                OsString::from("/tmp/extra"),
                OsString::from("--add-dir"),
                OsString::from("/tmp/more"),
                OsString::from("--resume"),
                OsString::from("sess-1"),
            ]
        );

        let resume = parse_tui_args(["--resume"].into_iter().map(OsString::from)).expect("bare resume");
        assert_eq!(resume.1, vec![OsString::from("--sessions")]);

        assert!(parse_tui_args(["--cwd="].into_iter().map(OsString::from)).is_none());
        assert!(parse_tui_args(["--plan"].into_iter().map(OsString::from)).is_none());
        assert!(parse_tui_args(["--resume", "--session=s1"].into_iter().map(OsString::from)).is_none());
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

        // Dangling target gets repaired while preserving custom name and env.
        fs::write(
            cfg_dir.join("settings.json"),
            serde_json::to_vec_pretty(&json!({
                "agents": {
                    "custom": [{
                        "id": "horon",
                        "name": "My Horon",
                        "command": "/nonexistent/deleted/horon-agent",
                        "args": ["acp"],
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
    fn settings_opt_outs_respect_native_surfaces_and_keep_tui() {
        assert!(!is_opted_out_value(&json!({})));
        assert!(is_opted_out_value(&json!({"native_surfaces": false})));
        assert!(!is_opted_out_value(&json!({"native_surfaces": true})));
        assert!(is_opted_out_value(
            &json!({"agents": {"keep_tui": ["claude", "horon"]}})
        ));
        assert!(!is_opted_out_value(&json!({"agents": {"keep_tui": ["claude"]}})));
    }
}

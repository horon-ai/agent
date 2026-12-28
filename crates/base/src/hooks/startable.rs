//! Hooks whose command cannot start.
//!
//! An observer that does not start only leaves a line in the log, and a
//! `pre_tool` gate that does not start lets every call through. Both look like
//! hooks that work, so whoever wrote them is told here.

use crate::config::HooksConfig;
use horon_agent_platform::fs::{find_on_path, is_executable};
use std::path::Path;

/// Each command in `hooks` that cannot start, with why, under its setting.
pub fn that_cannot_start(hooks: &HooksConfig) -> Vec<String> {
    let mut found = Vec::new();
    for (event, commands) in [
        ("pre_tool", &hooks.pre_tool),
        ("pre_tool_transform", &hooks.pre_tool_transform),
        ("pre_request", &hooks.pre_request),
        ("post_tool", &hooks.post_tool),
        ("post_tool_feedback", &hooks.post_tool_feedback),
        ("turn_start", &hooks.turn_start),
        ("turn_end", &hooks.turn_end),
        ("session_start", &hooks.session_start),
        ("session_end", &hooks.session_end),
    ] {
        let commands = commands.iter().flat_map(|commands| commands.iter()).map(str::trim);
        for command in commands.filter(|command| !command.is_empty()) {
            if let Some(why) = why_not(command) {
                let outcome = match event {
                    "pre_tool" => "the hook does not run and every tool call is allowed",
                    _ => "the hook does not run",
                };
                found.push(format!("hooks.{event}: {why}, so {outcome}"));
            }
        }
    }
    found
}

/// Warn on standard error about a `pre_tool` gate that stops nothing.
pub fn warn_about_the_gate(hooks: &HooksConfig) {
    if super::hooks_suppressed() {
        return;
    }
    for note in that_cannot_start(hooks) {
        if note.starts_with("hooks.pre_tool:") {
            eprintln!("warning: {note}");
        }
    }
}

fn why_not(command: &str) -> Option<String> {
    let parts = match crate::terminal_launch::parse_hook_command(command) {
        Ok(parts) => parts,
        Err(error) => return Some(format!("`{command}`: {error}")),
    };
    let named = parts.first()?;
    if named.is_empty() {
        return Some(format!("`{command}` has an empty program name"));
    }
    let program = super::expand_home(named);
    let is_bare_name = !named.contains(std::path::is_separator)
        && matches!(
            Path::new(named).components().collect::<Vec<_>>().as_slice(),
            [std::path::Component::Normal(_)]
        );
    if is_bare_name {
        return find_on_path(named)
            .is_none()
            .then(|| format!("no program `{named}` on PATH"));
    }
    // Looked up from the folder of the session, which is not known here.
    if program.is_relative() || is_executable(&program) {
        return None;
    }
    let what = if program.exists() {
        "is not executable"
    } else {
        "does not exist"
    };
    Some(format!("{} {what}", program.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hook_that_cannot_start_is_named_with_what_follows() {
        let folder = tempfile::tempdir().unwrap();
        let notes = |event: &str, command: &str| {
            let text = format!("{event} = {}", toml::Value::from(command));
            that_cannot_start(&toml::from_str(&text).unwrap())
        };
        let missing = notes("pre_tool", &format!("'{}'", folder.path().join("gate").display()));
        assert!(missing[0].contains("does not exist") && missing[0].contains("every tool call is allowed"));
        assert!(notes("turn_end", "no-such-program-here -x")[0].ends_with("on PATH, so the hook does not run"));
        assert!(notes("pre_tool", "sh -c \"x")[0].contains("unterminated quote"));
        assert!(notes("pre_tool", "''")[0].contains("empty program name"));
        assert!(notes("pre_tool", "\"\" --flag")[0].contains("empty program name"));
        assert!(notes("pre_tool", "/")[0].contains("is not executable"));
        assert_eq!(
            notes("pre_tool", "scripts/"),
            [""; 0],
            "relative path with trailing slash"
        );
        assert_eq!(notes("pre_tool", ""), [""; 0]);
        assert_eq!(notes("pre_tool", "./scripts/gate"), [""; 0], "relative to the session");
        let runs = std::env::current_exe().unwrap();
        assert_eq!(notes("pre_tool", &format!("'{}' --list", runs.display())), [""; 0]);
    }
}

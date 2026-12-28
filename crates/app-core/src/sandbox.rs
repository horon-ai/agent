//! `[sandbox]`: what a process the model starts may change and reach.
//!
//! The operating system confines the shells, monitors, Python kernels and
//! debuggers a model asks for to the workspace. Programs a person configured
//! (MCP servers, packages, language servers, hooks) keep their own rights.
//!
//! A sandbox that cannot be applied refuses the command: running it without one
//! is what the setting exists to prevent. Everything a confined command could
//! rewrite is checked before it widens the limits of the next one.

use anyhow::{Context as _, Result};
use horon_agent_platform::process::{Confinement, confine};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) fn enabled() -> bool {
    crate::config::config().sandbox.enabled
}

/// The limits of the processes a session starts; `None` while the sandbox is off.
///
/// `workspace` is the session's own directory, never one a call names.
pub(crate) fn limits(session_id: &str, workspace: Option<&Path>) -> Result<Option<Confinement>> {
    let config = crate::config::config();
    if !config.sandbox.enabled {
        return Ok(None);
    }
    let workspace = match workspace {
        Some(folder) => folder.to_path_buf(),
        None => std::env::current_dir().context("the sandbox needs a working directory")?,
    };
    let mut writable = vec![std::env::temp_dir(), PathBuf::from("/tmp")];
    writable.extend(crate::tool::tool_scratch_dir_for_risk());
    writable.extend(crate::tool::session_additional_dirs(session_id));
    writable.extend(config.sandbox.writable.iter().map(|folder| from_home(folder)));
    writable.extend(git_folder(&workspace));
    writable.push(workspace);
    Ok(Some(Confinement {
        writable,
        network: config.sandbox.network,
    }))
}

/// Confine `command`, or hand it back unchanged while the sandbox is off.
///
/// Call it before the environment and the pipes are set: where the system's own
/// tool applies the limits, the answer is a new command.
pub(crate) fn apply(command: Command, limits: Option<&Confinement>) -> Result<Command> {
    match limits {
        Some(limits) => {
            confine(command, limits).context("`[sandbox]` is on, but it cannot be applied here, so nothing was run")
        }
        None => Ok(command),
    }
}

/// Refuse a folder outside the limits as the working directory of a child
/// session, whose own limits would start from it.
pub(crate) fn check_child_folder(session_id: &str, workspace: Option<&Path>, folder: &str) -> Result<()> {
    let Some(limits) = limits(session_id, workspace)? else {
        return Ok(());
    };
    let target = workspace.map_or_else(|| PathBuf::from(folder), |workspace| workspace.join(folder));
    let target = std::fs::canonicalize(&target).with_context(|| format!("cannot open {}", target.display()))?;
    let inside = limits.writable.iter().any(|root| {
        let root = std::fs::canonicalize(root);
        root.is_ok_and(|root| target.starts_with(root))
    });
    anyhow::ensure!(
        inside,
        "`[sandbox]` is on: a child cannot work in {}, which is outside this session's folders",
        target.display()
    );
    Ok(())
}

/// Why a confined command may have failed, for the model that has to choose what
/// to do next. `None` when its output shows no sign of the sandbox.
pub(crate) fn denial_note(output: &str, exit_code: Option<i32>) -> Option<String> {
    denial_note_for(&crate::config::config().sandbox, output, exit_code)
}

fn denial_note_for(config: &crate::config::SandboxConfig, output: &str, exit_code: Option<i32>) -> Option<String> {
    const SIGNS: [&str; 5] = [
        "operation not permitted",
        "permission denied",
        "permissionerror",
        "eperm",
        "eacces",
    ];
    const NETWORK_SIGNS: [&str; 13] = [
        "resolve host",
        "name resolution",
        "nodename nor servname",
        "eai_again",
        "enotfound",
        "eai_noname",
        "connect to server",
        "network is unreachable",
        "enetunreach",
        "ehostunreach",
        "no route to host",
        "npm error network",
        "npm err! network",
    ];
    if exit_code.is_none_or(|code| code == 0) {
        return None;
    }
    let notice = config.notice()?;
    let shows = |signs: &[&str]| signs.iter().any(|sign| contains_ascii_icase(output, sign));
    let denied = shows(&SIGNS) || (!config.network && shows(&NETWORK_SIGNS));
    denied.then(|| format!("\n[sandbox: {notice}. Only a person can change this, in `[sandbox]` of config.toml.]"))
}

fn contains_ascii_icase(haystack: &str, needle_lower: &str) -> bool {
    let needle = needle_lower.as_bytes();
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

fn from_home(folder: &str) -> PathBuf {
    match (folder.strip_prefix("~/"), horon_agent_platform::paths::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(folder),
    }
}

/// The folder git writes for `workspace` when it lies outside it: the workspace
/// is a subfolder of a repository or a linked worktree.
///
/// A confined command can replace the workspace's own `.git`, so one that points
/// elsewhere counts only when the other side, which such a command cannot write,
/// agrees with it.
fn git_folder(workspace: &Path) -> Option<PathBuf> {
    let (entry, kind) = workspace.ancestors().find_map(|folder| {
        let entry = folder.join(".git");
        // A symbolic link is not followed: it could name any folder.
        match std::fs::symlink_metadata(&entry) {
            Ok(found) => Some((entry, found.file_type())),
            Err(_) => None,
        }
    })?;
    if kind.is_dir() {
        return is_repository(&entry).then_some(entry);
    }
    if !kind.is_file() {
        return None;
    }
    let Ok(text) = std::fs::read_to_string(&entry) else {
        return None;
    };
    let named = entry.parent()?.join(text.trim().strip_prefix("gitdir:")?.trim());
    // `<repository>/worktrees/<name>`, whose `gitdir` file names this `.git`.
    let (Ok(own), Ok(entry)) = (std::fs::canonicalize(named), std::fs::canonicalize(&entry)) else {
        return None;
    };
    let gitdir_file = own.join("gitdir");
    if !std::fs::metadata(&gitdir_file).is_ok_and(|meta| meta.is_file()) {
        return None;
    }
    let Ok(back) = std::fs::read_to_string(&gitdir_file) else {
        return None;
    };
    if !std::fs::canonicalize(own.join(back.trim())).is_ok_and(|back| back == entry) {
        return None;
    }
    let worktrees = own.parent()?;
    let shared = worktrees.parent()?;
    (worktrees.ends_with("worktrees") && is_repository(shared)).then(|| shared.to_path_buf())
}

fn is_repository(folder: &Path) -> bool {
    folder.join("HEAD").is_file() && folder.join("objects").is_dir()
}

#[cfg(test)]
#[path = "sandbox_tests.rs"]
mod tests;

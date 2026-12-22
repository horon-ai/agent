//! The commands `bash` starts: the platform's shell, inside the session's
//! sandbox, with the non-interactive environment.

use super::login_state::LoginState;
use super::{non_interactive_env, non_interactive_env_enabled, tool_scratch_dir};
use anyhow::Result;
use horon_agent_platform::process::Confinement;
use std::path::Path;
use std::process::{Command as StdCommand, Stdio};
use tokio::process::Command as TokioCommand;

/// Build the shell command for `cmd_str` and apply the non-interactive
/// environment to it.
///
/// The shell itself (`bash -c`, `cmd.exe /D /S /C`, and the quoting each needs)
/// comes from the platform adapter; the scratch directory is passed through the
/// same call so a child's temporary files land there. `login` is what the user's
/// login files set up, for a daemon that did not inherit it.
pub(super) fn build_shell_command(
    cmd_str: &str,
    pty: bool,
    sandbox: Option<&Confinement>,
    login: Option<&LoginState>,
) -> Result<TokioCommand> {
    // Only a POSIX shell reads the temporary-directory variables, so the
    // scratch directory is created and passed only where the platform uses it.
    let scratch = if horon_agent_platform::term::passes_scratch_dir_to_shell() {
        tool_scratch_dir()
    } else {
        None
    };
    let shell = horon_agent_platform::process::shell_command(cmd_str, scratch.as_deref());
    let mut shell = crate::sandbox::apply(shell, sandbox)?;
    if let Some(login) = login {
        login.apply(&mut shell);
    }
    let mut cmd = TokioCommand::from(shell);
    // Callers add their own variables after this, so those keep the last word.
    if non_interactive_env_enabled() {
        for (name, value) in non_interactive_env(pty) {
            cmd.env(name, value.as_ref());
        }
    }
    Ok(cmd)
}

pub(super) fn configure_background_command_stdio(command: &mut TokioCommand) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
}

/// Build the detached wrapper that runs `command` outside this session.
///
/// `None` means this platform has no local shell that can record the command's
/// final working directory, so the caller must not take the detached path.
pub(super) fn build_detached_shell_wrapper(
    command: &str,
    cwd_capture: Option<&Path>,
    sandbox: Option<&Confinement>,
    login: Option<&LoginState>,
) -> Result<Option<StdCommand>> {
    let Some(shell) = horon_agent_platform::term::detached_shell_command(command, cwd_capture) else {
        return Ok(None);
    };
    let mut cmd = crate::sandbox::apply(shell, sandbox)?;
    if let Some(login) = login {
        login.apply(&mut cmd);
    }
    set_child_environment(&mut cmd);
    Ok(Some(cmd))
}

/// The environment of a program that runs without the shell this module starts.
pub(in crate::tool) fn set_child_environment(cmd: &mut StdCommand) {
    if non_interactive_env_enabled() {
        for (name, value) in non_interactive_env(false) {
            cmd.env(name, value.as_ref());
        }
    }
    if let Some(dir) = tool_scratch_dir() {
        cmd.env("TMPDIR", &dir).env("HORON_AGENT_SCRATCH_DIR", dir);
    }
}

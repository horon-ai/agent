//! `cloud attach`: continue a moved session in this terminal, on its host.
//!
//! The client of that host runs there, over `ssh -t`, so both ends of its
//! connection to the daemon are the same version.

use anyhow::{Result, bail};
use std::process::Command;

use super::cloud_move::Target;

/// Replace this process with the remote client, on `session_id`.
pub(super) fn exec(session_id: &str, host: &str, repo_root: Option<&str>, target: &Target) -> Result<()> {
    let mut command = command(session_id, host, repo_root, target)?;
    let error = horon_agent_platform::replace_process(&mut command);
    bail!("failed to attach to `{host}`: {error}")
}

fn command(session_id: &str, host: &str, repo_root: Option<&str>, target: &Target) -> Result<Command> {
    let remote = target.remote_command(&["--resume", session_id], repo_root);
    let Some(transport) = target.transport.as_deref() else {
        let mut command = Command::new("ssh");
        command.args(["-t", "--", host]).arg(remote);
        return Ok(command);
    };
    let mut parts = transport.split_whitespace();
    let Some(program) = parts.next() else {
        bail!("empty --transport");
    };
    let mut command = Command::new(program);
    command.args(parts).arg(remote);
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attach_runs_the_client_of_the_host_in_the_project() {
        let target = Target {
            remote_binary: Some("horon-agent".into()),
            ..Target::default()
        };
        let command = command("session_a", "far", Some("/work/it's"), &target).expect("a command");
        let arguments: Vec<_> = command.get_args().map(|part| part.to_string_lossy()).collect();
        assert_eq!(command.get_program(), "ssh");
        assert_eq!(arguments[..3], ["-t", "--", "far"]);
        assert!(
            arguments[3].ends_with(r"cd '/work/it'\''s' && exec 'horon-agent' --no-update '--resume' 'session_a'"),
            "{}",
            arguments[3]
        );
    }
}

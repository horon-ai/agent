//! What a command says before it runs on settings or a daemon that are not the
//! ones the user meant.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;

use super::{Command, ServerCommand};
use crate::config::Config;

/// Stop a launch that would run on the defaults because `config.toml` cannot be
/// read, and warn before any other command. `run` reports the error in its own
/// output format, and a daemon only warns: clients wait for one that reloads.
pub(super) fn check_config_file(command: &Option<Command>) -> Result<()> {
    if matches!(
        command,
        Some(Command::Config { .. } | Command::Run { .. } | Command::Update | Command::Version { .. })
    ) {
        return Ok(());
    }
    let read = config_file_was_read();
    if matches!(
        command,
        None | Some(
            Command::Acp
                | Command::ApiBridge { .. }
                | Command::CompactText { .. }
                | Command::Repl
                | Command::Rpc { .. }
                | Command::Server {
                    action: ServerCommand::Start { .. }
                }
        )
    ) {
        return read;
    }
    if let Err(error) = read {
        eprintln!("Warning: {error}");
    }
    Ok(())
}

/// Fail when `config.toml` is there but its settings are not in force.
pub(super) fn config_file_was_read() -> Result<()> {
    match Config::file_error() {
        Some(error) => {
            anyhow::bail!("{error}\nNone of its settings apply until it is fixed; see `horon config check`.")
        }
        None => Ok(()),
    }
}

/// Warn once when the daemon on `socket` is not one this Horon home knows.
///
/// The socket follows the runtime directory, not the home, so a second
/// `HORON_HOME` reaches the first one's daemon, with its providers, settings
/// and sessions. A daemon registers in its own home right after it starts.
pub(super) async fn warn_about_another_home(socket: &std::path::Path) {
    static CHECKED: AtomicBool = AtomicBool::new(false);
    if CHECKED.swap(true, Ordering::Relaxed) {
        return;
    }
    for _ in 0..5 {
        let registered = crate::registry::find_server_by_socket_sync(socket)
            .is_some_and(|info| horon_agent_platform::is_process_running(info.pid));
        if registered {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let home = match crate::storage::horon_agent_dir() {
        Ok(home) => home.display().to_string(),
        Err(error) => format!("this home ({error})"),
    };
    eprintln!(
        "Warning: the running daemon on {} is not registered in {home}. It probably belongs to another HORON_HOME, and its providers, settings and sessions are the ones in use. Give each home its own HORON_AGENT_RUNTIME_DIR, or use --isolated-profile <name>.",
        socket.display()
    );
}

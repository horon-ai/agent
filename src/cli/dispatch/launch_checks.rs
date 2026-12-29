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

/// Fail when `config.toml` is there but its settings are not in force, or the
/// folders it stands in are closed to this user.
pub(super) fn config_file_was_read() -> Result<()> {
    if let Ok(home) = crate::storage::horon_agent_dir()
        && let Some(closed) = closed_folder(&home)
    {
        anyhow::bail!(closed);
    }
    match Config::file_error() {
        Some(error) => {
            anyhow::bail!("{error}\nNone of its settings apply until it is fixed; see `horon config check`.")
        }
        None => Ok(()),
    }
}

/// What to tell a user who cannot open the home or the sessions in it.
///
/// One run with `sudo` is enough: what it writes belongs to root and is closed
/// to everybody else. Without this, a closed home reads as one without a
/// provider, and closed sessions as "Permission denied" about nothing.
fn closed_folder(home: &std::path::Path) -> Option<String> {
    let sessions = home.join("sessions");
    let (folder, metadata) = [home.to_path_buf(), sessions.join(".catalog.dirty"), sessions]
        .into_iter()
        .find_map(
            |folder| match (std::fs::read_dir(&folder), std::fs::metadata(&folder)) {
                (Err(error), Ok(metadata)) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    Some((folder, metadata))
                }
                _ => None,
            },
        )?;
    let has_unix_mode = horon_agent_platform::fs::mode_bits(&metadata).is_some();
    let owned_by_user = horon_agent_platform::fs::verify_private_dir_metadata(&metadata).is_ok();
    Some(format_closed_folder(home, &folder, has_unix_mode, owned_by_user))
}

fn shell_quote(path: &std::path::Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn format_closed_folder(
    home: &std::path::Path,
    folder: &std::path::Path,
    has_unix_mode: bool,
    owned_by_user: bool,
) -> String {
    let shown = folder.display();
    if !has_unix_mode {
        return format!(
            "Horon cannot open {shown}: its permissions or owner keep you out. \
             Check the folder's permissions and owner."
        );
    }
    if owned_by_user {
        let quoted = shell_quote(folder);
        return format!("Horon cannot open {shown}: its permissions keep you out. `chmod 700 -- {quoted}` opens it.");
    }
    let quoted = shell_quote(home);
    format!(
        "Horon cannot open {shown}: it belongs to another user, as after a run with sudo. \
         `sudo chown -R \"$(id -un)\" -- {quoted}` gives it back to you."
    )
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

#[cfg(test)]
mod tests {
    use super::{closed_folder, format_closed_folder};
    use std::path::Path;

    #[test]
    fn a_home_that_opens_or_is_not_there_is_no_reason_to_stop() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(closed_folder(home.path()), None);
        std::fs::create_dir(home.path().join("sessions")).unwrap();
        assert_eq!(closed_folder(home.path()), None);
        assert_eq!(closed_folder(&home.path().join("not-yet")), None);
    }

    #[test]
    fn closed_folder_messages_quote_paths_and_omit_unix_commands_without_mode_bits() {
        let home = Path::new("/tmp/o'neil/.horon");
        let sessions = Path::new("/tmp/o'neil/.horon/sessions");

        let own_unix = format_closed_folder(home, sessions, true, true);
        assert!(
            own_unix.contains("chmod 700 -- '/tmp/o'\\''neil/.horon/sessions'"),
            "{own_unix}"
        );

        let sudo_unix = format_closed_folder(home, sessions, true, false);
        assert!(
            sudo_unix.contains("sudo chown -R \"$(id -un)\" -- '/tmp/o'\\''neil/.horon'"),
            "{sudo_unix}"
        );

        let windows = format_closed_folder(
            Path::new(r"C:\Users\o'neil\.horon"),
            Path::new(r"C:\Users\o'neil\.horon\sessions"),
            false,
            true,
        );
        assert!(!windows.contains("chmod") && !windows.contains("sudo"), "{windows}");
        assert!(windows.contains("permissions and owner"), "{windows}");
    }
}

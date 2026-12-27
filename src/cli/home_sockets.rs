//! Keep the daemons of two Horon homes apart.
//!
//! The socket follows the runtime directory, which every home of one user
//! shares, so a second `HORON_HOME` used to reach the first one's daemon, with
//! its providers, settings and sessions. The first home to start a daemon still
//! gets the shared socket; a home that finds another one's daemon there uses a
//! runtime directory of its own, and finds its daemon there again later.
//!
//! An explicit socket or `HORON_AGENT_RUNTIME_DIR` is the user's own choice and
//! is left alone; `launch_checks::warn_about_another_home` covers that case.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;

use super::args::{Args, Command};
use crate::server;

const RUNTIME_DIR_ENV: &str = "HORON_AGENT_RUNTIME_DIR";

/// Move this process, and every child it starts, to the sockets of its home.
pub(super) async fn select(args: &Args) -> Result<()> {
    let elsewhere = args.ssh.is_some() || args.socket.is_some();
    let never_dials = matches!(
        args.command,
        Some(Command::Version { .. } | Command::Config { .. } | Command::InstallRelease { .. })
    );
    let chosen = [RUNTIME_DIR_ENV, "HORON_AGENT_SOCKET", "HORON_AGENT_API_SOCKET"]
        .iter()
        .any(|name| std::env::var_os(name).is_some());
    if elsewhere || never_dials || chosen {
        return Ok(());
    }
    let home = canonical(&crate::storage::horon_agent_dir()?);
    let own = own_runtime_dir(&home);
    if !uses_own_dir(&home, &server::default_socket_path(), &own.join("horon-agent.sock")).await {
        return Ok(());
    }
    std::fs::create_dir_all(&own)?;
    horon_agent_platform::set_permissions_private_dir(&own)?;
    crate::env::set_var(RUNTIME_DIR_ENV, &own);
    Ok(())
}

/// Whether the daemon of `home` is, or has to be, on its `own` socket.
async fn uses_own_dir(home: &Path, shared: &Path, own: &Path) -> bool {
    if !server::has_live_listener(shared).await {
        return server::has_live_listener(own).await;
    }
    let asked = tokio::time::timeout(Duration::from_millis(500), async {
        server::Client::connect_with_path(shared.to_path_buf())
            .await?
            .daemon_home()
            .await
    })
    .await;
    match asked {
        Ok(Ok(Some(served))) => canonical(&served) != home,
        // Too old or too busy to say whose it is: keep the shared socket.
        Ok(Ok(None) | Err(_)) | Err(_) => false,
    }
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn own_runtime_dir(home: &Path) -> PathBuf {
    crate::storage::runtime_dir().join(super::launch_profile::digest_name("horon-home", home))
}

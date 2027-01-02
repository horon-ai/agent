//! `horon server stop`.
use anyhow::Result;
use serde::Serialize;

/// Stop the running background server gracefully and clear its socket.
///
/// Intended for use after an upgrade so the next launch starts the freshly
/// installed binary instead of a surviving daemon running old code.
///
/// Steps:
/// 1. Look up the daemon owning the active socket in the server registry and
///    send it SIGTERM (the daemon has a graceful SIGTERM handler).
/// 2. Wait for the listener to go away (bounded), escalating to SIGKILL only if
///    the process refuses to exit.
/// 3. Reap any leftover stale socket so a later launch binds cleanly.
pub(crate) async fn run_server_stop_command(force: bool, emit_json: bool) -> Result<()> {
    use std::time::{Duration, Instant};

    let socket = crate::server::socket_path();
    let had_listener = crate::server::has_live_listener(&socket).await;
    let server_info = crate::registry::find_server_by_socket_sync(&socket);
    let running = had_listener
        || server_info
            .as_ref()
            .is_some_and(|server| horon_agent_platform::is_process_running(server.pid));

    // Asked only when there is something to lose.
    if !force && running {
        let msg = "`horon-agent server stop` terminates the daemon and drops any live headless/swarm sessions. \
Prefer `horon-agent server reload` to pick up an upgrade gracefully. \
Re-run with `--force` if you really want to stop the server.";
        if emit_json {
            println!(
                "{}",
                serde_json::json!({
                    "stopped": false,
                    "force_required": true,
                    "detail": msg,
                })
            );
        } else {
            eprintln!("{msg}");
        }
        crate::logging::exit(1);
    }

    #[derive(Serialize)]
    struct ServerStopReport {
        socket: String,
        had_listener: bool,
        signaled_pid: Option<u32>,
        stopped: bool,
        reaped_socket: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        restarted_pid: Option<u32>,
        detail: String,
    }
    let mut restarted_pid = None;

    let mut signaled_pid: Option<u32> = None;
    // Unix signals the group and can escalate to a forced kill; Windows
    // terminates the tree immediately, so there is nothing to escalate.
    let mut can_escalate = false;
    let mut stopped = false;
    let detail: String;

    if let Some(info) = server_info.as_ref() {
        let pid = info.pid;
        if horon_agent_platform::is_process_running(pid) {
            // The daemon spawns detached with setsid(), so it leads its own
            // process group. Signal the group so any helper children exit too.
            match horon_agent_platform::process::request_graceful_stop(pid) {
                Ok(horon_agent_platform::process::StopRequest::Signaled) => {
                    signaled_pid = Some(pid);
                    can_escalate = true;
                    detail = format!("Sent SIGTERM to horon-agent server (pid {pid}).");
                }
                Ok(horon_agent_platform::process::StopRequest::Terminated) => {
                    signaled_pid = Some(pid);
                    detail = format!("Terminated horon-agent server (pid {pid}).");
                }
                // `horon serve &` in a script shares the script's group.
                Err(_) if horon_agent_platform::terminate_process(pid, Duration::from_secs(5)) => {
                    signaled_pid = Some(pid);
                    detail = format!("Stopped horon-agent server (pid {pid}).");
                }
                Err(e) => {
                    detail = format!("Failed to signal horon-agent server (pid {pid}): {e}");
                }
            }
        } else {
            detail = format!("Registered horon-agent server (pid {pid}) is not running.");
        }
    } else if had_listener {
        // A listener answers but no registry entry maps to it. We deliberately
        // do not guess a pid; just reap the socket below once the listener is
        // gone. (This is rare: a daemon that bound the socket but never wrote a
        // registry entry.)
        detail =
            "Found a live server socket this Horon home did not start; it may belong to another HORON_HOME.".into();
    } else {
        detail = "No running horon-agent server found.".to_string();
    }

    // Wait for the listener to disappear after signalling. Escalate to a forced
    // kill once if the daemon does not exit within the graceful window (5s
    // graceful + 2s forced-kill confirmation).
    if signaled_pid.is_some() || had_listener {
        let deadline = Instant::now() + Duration::from_secs(7);
        let mut escalated = false;
        loop {
            // An open client starts a server again as soon as its own is gone.
            restarted_pid = crate::registry::find_server_by_socket_sync(&socket)
                .map(|server| server.pid)
                .filter(|pid| signaled_pid.is_some_and(|stopped| stopped != *pid));
            if restarted_pid.is_some() {
                break;
            }
            let listener_gone = !crate::server::has_live_listener(&socket).await;
            let process_gone = signaled_pid
                .map(|pid| !horon_agent_platform::is_process_running(pid))
                .unwrap_or(true);
            if listener_gone && process_gone {
                stopped = true;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            if can_escalate
                && !escalated
                && Instant::now() + Duration::from_secs(2) >= deadline
                && let Some(pid) = signaled_pid
                && horon_agent_platform::is_process_running(pid)
            {
                if let Err(error) = horon_agent_platform::process::force_stop_process_group(pid) {
                    crate::logging::warn(&format!("could not kill horon-agent server (pid {pid}): {error}"));
                }
                escalated = true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    } else {
        stopped = true;
    }

    // Reap any stale socket the (now-dead) daemon left behind so the next launch
    // binds cleanly instead of wedging in a connect-retry loop.
    let reaped = crate::server::reap_stale_socket_if_dead(&socket).await;

    if emit_json {
        let report = ServerStopReport {
            socket: socket.display().to_string(),
            had_listener,
            signaled_pid,
            stopped,
            reaped_socket: reaped,
            restarted_pid,
            detail: detail.clone(),
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        if !detail.is_empty() {
            println!("{detail}");
        }
        if stopped && signaled_pid.is_some() {
            println!("horon-agent server stopped.");
        } else if stopped && !had_listener && signaled_pid.is_none() {
            // Nothing was running; this is still a success for an installer.
        } else if let Some(pid) = restarted_pid {
            println!(
                "horon-agent server stopped, but an open client started a new one (pid {pid}). Close the clients first, then run this again."
            );
        } else if !stopped {
            println!("horon-agent server is still running or shutting down. Re-run if needed.");
        }
        if reaped {
            println!("Cleared a stale horon-agent socket.");
        }
    }
    if !stopped {
        crate::logging::exit(1);
    }
    Ok(())
}

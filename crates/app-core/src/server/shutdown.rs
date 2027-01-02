//! Unified child-process teardown for daemon termination, `exec` reload, and
//! CLI exits.
//!
//! `std::process::exit` and Unix `exec` (`replace_process`) bypass every Rust
//! `Drop` impl and process-global static registry. Without explicit shutdown
//! here, watched monitor commands, Python `eval` kernels, Chromium browser
//! sessions, DAP debuggers, LSP language servers, MCP stdio servers, package
//! children, sleep inhibitors (`caffeinate`/`systemd-inhibit`), active
//! foreground `bash` commands, and detached tasks owned by this daemon survive
//! as `PPID=1` orphans or unreaped zombies.

use horon_agent_agent_runtime::InterruptSignal;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OnceCell, RwLock};

/// Overall bound on subsystem teardown so `horon server stop` never escalates
/// to `SIGKILL` mid-cleanup.
const SUBSYSTEM_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(2500);
/// Bound on the final backstop sweep for any remaining direct stdio MCP or
/// session-registered child groups.
const BACKSTOP_SWEEP_TIMEOUT: Duration = Duration::from_millis(1200);
/// Grace period between `SIGTERM` and `SIGKILL` during the final backstop sweep.
const BACKSTOP_GROUP_GRACE: Duration = Duration::from_millis(400);
/// Bound on reaping each backstop-terminated leader PID.
const BACKSTOP_REAP_WAIT: Duration = Duration::from_millis(300);

/// Why the current process is tearing down its child trees.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ShutdownMode {
    /// Process is exiting (`SIGTERM`/`SIGINT`/`SIGHUP`, temporary server owner
    /// gone, CLI exit/signal) with no idle read guard held: tear down every
    /// owned child tree, including active foreground commands, live in-process
    /// tasks, left helper groups, and detached tasks parented by this process.
    Terminate,
    /// Process is exiting after acquiring `reload_when_idle::try_exit` (which
    /// holds `BackgroundTaskManager::try_idle_guard()` proving no in-process
    /// tasks are running): drain left helper groups and detached tasks without
    /// acquiring `tasks.write()` (which would self-deadlock against the held
    /// read guard).
    TerminateIdle,
    /// Process image is about to be replaced via immediate `exec` reload:
    /// tear down all non-detached child trees while preserving reload-persisted
    /// `detached` tasks for the replacement daemon image to monitor and reap.
    Reload,
    /// Process image is about to be replaced via idle auto-update `exec` while
    /// holding `reload_when_idle::try_idle`: drain left helper groups and all
    /// non-detached subsystems without taking `tasks.write()`.
    ReloadIdle,
}

impl ShutdownMode {
    fn is_terminate(self) -> bool {
        matches!(self, Self::Terminate | Self::TerminateIdle)
    }

    fn holds_idle_guard(self) -> bool {
        matches!(self, Self::TerminateIdle | Self::ReloadIdle)
    }
}

/// Tear down and reap all child-process subsystems before `exit` or `exec`.
pub(crate) async fn shutdown_child_processes(
    mode: ShutdownMode,
    reason: &str,
    shutdown_signals: Option<&RwLock<HashMap<String, InterruptSignal>>>,
    mcp_pool: Option<&OnceCell<Arc<crate::mcp::SharedMcpPool>>>,
) {
    let terminate = mode.is_terminate();
    let holding_idle_guard = mode.holds_idle_guard();

    // 1. Signal active turns first on full termination so cooperative foreground
    //    `bash` / `eval` calls begin cancelling immediately.
    if terminate && let Some(signals) = shutdown_signals {
        let guard = signals.read().await;
        for signal in guard.values() {
            signal.fire();
        }
    }

    // 2. Release synchronous global children immediately so nothing spawns new
    //    package observers or holds sleep assertions while async teardown runs.
    crate::server::idle_monitors::shutdown_power_inhibitor();
    crate::extensions::observer::shutdown_all();

    // 3. Shut down all child-owning subsystems concurrently within one bounded
    //    window so a wedged child in one subsystem cannot stall the rest.
    let server_pool = mcp_pool.and_then(OnceCell::get).cloned();
    let global_pool = crate::mcp::get_shared_pool();
    let stop_reason = reason.to_string();

    let subsystem_shutdown = async move {
        let monitor_stop = async {
            drop(tokio::task::spawn_blocking(crate::tool::monitor::shutdown_all).await);
        };
        let eval_stop = crate::tool::eval::shutdown_all();
        let browser_stop = crate::tool::browser::shutdown_all();
        let debug_stop = crate::tool::debug::shutdown_all();
        let package_mcp_stop = crate::tool::session_mcp::shutdown_all_package_mcp();
        let package_ext_stop = crate::extensions::invoke::shutdown_all();
        let lsp_stop = horon_agent_lsp::Client::shutdown_all();
        let mcp_pools_stop = async move {
            if let Some(pool) = server_pool {
                pool.disconnect_all().await;
            }
            if let Some(pool) = global_pool {
                pool.disconnect_all().await;
            }
        };
        let bg_stop = async move {
            let live_or_left = async {
                if holding_idle_guard {
                    crate::background::global().stop_left_groups().await;
                } else {
                    crate::background::global().stop_live_tasks(&stop_reason).await;
                }
            };
            let detached_stop = async {
                if terminate {
                    crate::background::global().stop_detached_children(&stop_reason).await;
                }
            };
            tokio::join!(live_or_left, detached_stop);
        };

        tokio::join!(
            monitor_stop,
            eval_stop,
            browser_stop,
            debug_stop,
            package_mcp_stop,
            package_ext_stop,
            lsp_stop,
            mcp_pools_stop,
            bg_stop,
        );
    };

    if tokio::time::timeout(SUBSYSTEM_SHUTDOWN_TIMEOUT, subsystem_shutdown)
        .await
        .is_err()
    {
        crate::logging::warn("Shutdown: child subsystem teardown exceeded 2.5s; proceeding to backstop sweep");
    }

    // 4. Backstop sweep: terminate and reap any remaining direct stdio MCP
    //    children (such as busy per-session or ACP servers) and any remaining
    //    session-registered root PIDs (sparing detached entries on `Reload`).
    let backstop = async move {
        let mcp_backstop = crate::mcp::McpClient::terminate_remaining_direct_children();
        let session_backstop = async move {
            let remaining = crate::session_processes::live_root_pids(terminate);
            if remaining.is_empty() {
                return;
            }
            let sweeps = remaining.into_iter().map(|pid| {
                tokio::task::spawn_blocking(move || {
                    if !horon_agent_platform::is_process_running(pid) {
                        drop(horon_agent_platform::try_reap_child_process(pid));
                        return;
                    }
                    horon_agent_platform::terminate_process_group(pid, BACKSTOP_GROUP_GRACE);
                    if let Err(error) = horon_agent_platform::reap_child_process(pid, BACKSTOP_REAP_WAIT) {
                        crate::logging::warn(&format!("Shutdown backstop could not reap pid {pid}: {error}"));
                    }
                })
            });
            futures::future::join_all(sweeps).await;
        };
        tokio::join!(mcp_backstop, session_backstop);
    };

    if tokio::time::timeout(BACKSTOP_SWEEP_TIMEOUT, backstop).await.is_err() {
        crate::logging::warn("Shutdown: child backstop sweep exceeded 1.2s; continuing exit");
    }
}

/// Tear down every child tree owned by a standalone CLI invocation (`horon run`,
/// `horon repl`, or a CLI signal exit).
pub async fn shutdown_cli_children(reason: &str) {
    shutdown_child_processes(ShutdownMode::Terminate, reason, None, None).await;
}

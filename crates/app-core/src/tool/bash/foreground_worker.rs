//! Own local foreground jobs until completion or an intentional handoff.

use crate::tool::ToolContext;
use horon_agent_agent_runtime::InterruptSignal;
use horon_agent_platform::process::ProcessGroupGuard;
use std::time::Duration;
use tokio::task::{AbortHandle, JoinError, JoinHandle};

pub(super) fn prepare(
    ctx: &ToolContext,
    child_pid: u32,
    bridged: bool,
) -> (ProcessGroupGuard, Option<&InterruptSignal>) {
    let shutdown = ctx
        .graceful_shutdown_signal
        .as_ref()
        .filter(|_| !bridged && !crate::server::reload::process_reloads_in_place());
    (ProcessGroupGuard::new((!bridged).then_some(child_pid)), shutdown)
}

/// How long a cancelled command has between SIGTERM and SIGKILL.
const GRACE: Duration = Duration::from_secs(1);

/// Covers cancellation of the parent tool task, including parallel dispatch.
///
/// The worker is a task of its own, so a call that is dropped, as a cancelled
/// turn drops it, would leave the command running where nobody sees it.
pub(super) struct CancelOnDrop {
    worker: Option<AbortHandle>,
    pid: u32,
    /// Kill the group without asking it to end first.
    at_once: bool,
}

impl CancelOnDrop {
    pub(super) fn new<T>(at_once: bool, worker: &JoinHandle<T>, pid: u32) -> Self {
        Self {
            worker: Some(worker.abort_handle()),
            pid,
            at_once,
        }
    }

    fn cancel(&mut self) {
        let pid = self.pid;
        let Some(worker) = self.worker.take().filter(|worker| !worker.is_finished()) else {
            return;
        };
        if pid == 0 || !horon_agent_platform::process::process_groups_supported() {
            worker.abort();
            return;
        }
        // A server lives on, so there the command gets a moment to clean up. The
        // worker keeps the shell until then, because aborting it kills the shell,
        // and the rest of its group is then no longer asked.
        if !self.at_once {
            let worker = worker.clone();
            let ends = std::thread::Builder::new()
                .name(format!("horon-agent-end-{pid}"))
                .spawn(move || {
                    horon_agent_platform::terminate_process_group(pid, GRACE);
                    horon_agent_platform::process::kill_process_group(pid);
                    worker.abort();
                });
            match ends {
                Ok(_) => return,
                Err(error) => crate::logging::warn(&format!("could not end shell {pid} gently: {error}")),
            }
        }
        // Aborting first can reap the leader before the asynchronous group
        // guard runs. The CLI can also exit before that thread gets a turn.
        horon_agent_platform::process::kill_process_group(pid);
        worker.abort();
    }

    pub(super) fn disarm(&mut self) {
        self.worker = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// A deadline yields the live worker for promotion; shutdown stops and joins it.
pub(super) async fn wait<T>(
    shutdown: Option<&InterruptSignal>,
    timeout: Option<Duration>,
    worker: &mut JoinHandle<T>,
    owner: &mut CancelOnDrop,
) -> anyhow::Result<Option<Result<T, JoinError>>> {
    tokio::select! {
        biased;
        _ = async {
            match shutdown {
                Some(signal) => signal.notified().await,
                None => std::future::pending::<()>().await,
            }
        } => {
            owner.cancel();
            if let Err(error) = worker.await
                && !error.is_cancelled()
            {
                crate::logging::warn(&format!("Could not join the foreground worker during shutdown: {error}"));
            }
            anyhow::bail!("Foreground shell stopped during shutdown");
        }
        result = async {
            if let Some(duration) = timeout {
                match tokio::time::timeout(duration, &mut *worker).await {
                    Ok(result) => Some(result),
                    Err(_deadline) => {
                        crate::logging::debug("Foreground shell reached its handoff deadline");
                        None
                    }
                }
            } else {
                Some((&mut *worker).await)
            }
        } => Ok(result),
    }
}

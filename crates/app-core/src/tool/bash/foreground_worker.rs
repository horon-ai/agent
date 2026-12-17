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
    has_terminal: bool,
) -> (ProcessGroupGuard, Option<&InterruptSignal>) {
    let shutdown = ctx
        .graceful_shutdown_signal
        .as_ref()
        .filter(|_| !bridged && !crate::server::reload::process_reloads_in_place());
    let guard = ProcessGroupGuard::new((!bridged && (!has_terminal || shutdown.is_some())).then_some(child_pid));
    (guard, shutdown)
}

/// Covers cancellation of the parent tool task, including parallel dispatch.
pub(super) struct CancelOnDrop(Option<(AbortHandle, u32)>);

impl CancelOnDrop {
    pub(super) fn new<T>(owned: bool, worker: &JoinHandle<T>, pid: u32) -> Self {
        Self(owned.then(|| (worker.abort_handle(), pid)))
    }

    fn cancel(&mut self) {
        if let Some((handle, pid)) = self.0.take()
            && !handle.is_finished()
        {
            // Aborting first can reap the leader before the asynchronous group
            // guard runs. The CLI can also exit before that thread gets a turn.
            if pid != 0 && horon_agent_platform::process::process_groups_supported() {
                horon_agent_platform::process::kill_process_group(pid);
            }
            handle.abort();
        }
    }

    pub(super) fn disarm(&mut self) {
        self.0 = None;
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

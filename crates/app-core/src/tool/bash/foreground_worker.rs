//! Own local foreground jobs until completion or an intentional handoff.

use crate::tool::ToolContext;
use horon_agent_agent_runtime::InterruptSignal;
use horon_agent_platform::process::ProcessGroupGuard;
use std::process::ExitStatus;
use std::time::Duration;
use tokio::sync::oneshot;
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

/// End the process group of `pid` on a thread of its own, then call `ended`.
fn end_group(pid: u32, ended: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(format!("horon-agent-end-{pid}"))
        .spawn(move || {
            horon_agent_platform::terminate_process_group(pid, GRACE);
            horon_agent_platform::process::kill_process_group(pid);
            ended();
        })
        .map(drop)
}

/// The command of an unattended turn, which can outlive a reload of the server.
///
/// It ends with its call, unless the call handed it over to the background or a
/// reload is what ended the call.
pub(super) struct DetachedChild(Option<std::process::Child>);

impl DetachedChild {
    pub(super) fn new(child: std::process::Child) -> Self {
        Self(Some(child))
    }

    pub(super) fn id(&self) -> u32 {
        self.0.as_ref().map_or(0, std::process::Child::id)
    }

    /// The status of the command once it ended.
    pub(super) fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let Some(child) = &mut self.0 else {
            return Ok(None);
        };
        let status = child.try_wait()?;
        if status.is_some() {
            self.0 = None;
        }
        Ok(status)
    }

    /// Leave the command running for the background manager, which knows its pid.
    pub(super) fn hand_over(&mut self) {
        self.0 = None;
    }
}

impl Drop for DetachedChild {
    fn drop(&mut self) {
        let Some(mut child) = self.0.take().filter(|_| !crate::server::reload_requested()) else {
            return;
        };
        let pid = child.id();
        let reap = move || {
            if let Err(error) = child.wait() {
                crate::logging::warn(&format!("could not collect shell {pid}: {error}"));
            }
        };
        if let Err(error) = end_group(pid, reap) {
            crate::logging::warn(&format!("could not end shell {pid} gently: {error}"));
            horon_agent_platform::process::kill_process_group(pid);
        }
    }
}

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
            match end_group(pid, move || worker.abort()) {
                Ok(()) => return,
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

/// How long the output of a command stays awaited after its shell ended. A
/// process that holds the output longer was started to go on.
const HELPER_GRACE: Duration = Duration::from_secs(1);

/// What became of a foreground command.
pub(super) enum Waited<T> {
    Ended(Result<T, JoinError>),
    /// It still runs at its deadline.
    Deadline,
    /// Its shell ended, and a process it started, such as a server, goes on.
    HelperLeft(ExitStatus),
}

/// A deadline or a helper that goes on yields the live worker for promotion;
/// shutdown stops and joins it. `shell` tells when the shell ended.
pub(super) async fn wait<T>(
    shutdown: Option<&InterruptSignal>,
    timeout: Option<Duration>,
    shell: oneshot::Receiver<ExitStatus>,
    worker: &mut JoinHandle<T>,
    owner: &mut CancelOnDrop,
) -> anyhow::Result<Waited<T>> {
    let deadline = async {
        match timeout {
            Some(duration) => tokio::time::sleep(duration).await,
            None => std::future::pending().await,
        }
    };
    let helper = async {
        match shell.await {
            Ok(status) => {
                tokio::time::sleep(HELPER_GRACE).await;
                status
            }
            // The worker ended first, or a command that is never promoted runs.
            Err(_) => std::future::pending().await,
        }
    };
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
        result = &mut *worker => Ok(Waited::Ended(result)),
        status = helper => Ok(Waited::HelperLeft(status)),
        () = deadline => {
            crate::logging::debug("Foreground shell reached its handoff deadline");
            Ok(Waited::Deadline)
        }
    }
}

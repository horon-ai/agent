//! Own local foreground jobs until completion or an intentional handoff.

use crate::tool::ToolContext;
use horon_agent_agent_runtime::InterruptSignal;
use horon_agent_platform::process::{DetachedPipedChild, ProcessGroupGuard};
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::{AbortHandle, JoinError, JoinHandle};

use super::bash_pty::{BoxedReader, BoxedWriter, PtyPlan};

enum ForegroundProcess {
    Tokio(tokio::process::Child),
    Detached(DetachedPipedChild),
}

/// Owns a foreground shell child until it exits or the calling cell is dropped.
pub(super) struct ForegroundChild {
    process: Option<ForegroundProcess>,
    bridge_pid: Option<u32>,
    /// Keeps the shell subtree tied to this process on Windows.
    _bound: Option<Box<dyn Send + Sync>>,
}

impl ForegroundChild {
    pub(super) async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        let Some(process) = self.process.as_mut() else {
            return Err(std::io::Error::other("foreground child already reaped"));
        };
        let status = match process {
            ForegroundProcess::Tokio(child) => child.wait().await?,
            ForegroundProcess::Detached(child) => child.wait().await?,
        };
        self.process = None;
        Ok(status)
    }
}

impl Drop for ForegroundChild {
    fn drop(&mut self) {
        if let Some(pid) = self.bridge_pid {
            if horon_agent_platform::process::process_groups_supported() {
                // The group can still have live children after its leader exits.
                horon_agent_platform::process::kill_process_group(pid);
            } else if let Some(ForegroundProcess::Tokio(child)) = self.process.take() {
                drop(tokio::task::spawn_blocking(move || {
                    crate::tool::eval::stop_child(child)
                }));
            }
        }
    }
}

pub(super) struct SpawnedForeground {
    pub(super) child: ForegroundChild,
    pub(super) pid: u32,
    pub(super) stdin: Option<BoxedWriter>,
    pub(super) stdout: Option<BoxedReader>,
    pub(super) stderr: Option<BoxedReader>,
    pub(super) pipe_note: Option<&'static str>,
}

/// Spawn a foreground shell child, preferring the platform's direct detached
/// `posix_spawn` path (macOS) for piped commands and falling back to
/// `tokio::process::Command` elsewhere or when a PTY is attached.
pub(super) fn spawn_foreground_child(
    mut command: tokio::process::Command,
    plan: PtyPlan,
    start_dir: Option<&Path>,
    has_stdin_channel: bool,
    bridged: bool,
) -> anyhow::Result<SpawnedForeground> {
    if let Some(dir) = start_dir {
        command.current_dir(dir);
    }
    match plan {
        PtyPlan::Pipe { note } => {
            if let Some(mut detached) =
                horon_agent_platform::process::spawn_detached_piped(command.as_std(), has_stdin_channel).map_err(
                    |error| anyhow::anyhow!("Cannot start the shell: {error}. Is `bash` installed and on `PATH`?"),
                )?
            {
                drop(command);
                let pid = detached.id();
                let stdin = detached.stdin.take().map(|stdin| Box::new(stdin) as BoxedWriter);
                let stdout = detached.stdout.take().map(|stdout| Box::new(stdout) as BoxedReader);
                let stderr = detached.stderr.take().map(|stderr| Box::new(stderr) as BoxedReader);
                let bound = if bridged {
                    horon_agent_platform::process::try_end_with_this_process(pid)
                } else {
                    None
                };
                return Ok(SpawnedForeground {
                    child: ForegroundChild {
                        process: Some(ForegroundProcess::Detached(detached)),
                        bridge_pid: bridged.then_some(pid),
                        _bound: bound,
                    },
                    pid,
                    stdin,
                    stdout,
                    stderr,
                    pipe_note: note,
                });
            }
            horon_agent_platform::process::detach_from_terminal(command.as_std_mut());
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            // Never this process's own input: a server started from a terminal
            // still has it open, and a command that reads would take the keys
            // the user types into the client.
            command.stdin(if has_stdin_channel {
                Stdio::piped()
            } else {
                Stdio::null()
            });
            let mut child = command.spawn().map_err(|error| {
                anyhow::anyhow!("Cannot start the shell: {error}. Is `bash` installed and on `PATH`?")
            })?;
            drop(command);
            let pid = child.id().unwrap_or(0);
            let bound = if bridged {
                horon_agent_platform::process::try_end_with_this_process(pid)
            } else {
                None
            };
            let stdin = child.stdin.take().map(|stdin| Box::new(stdin) as BoxedWriter);
            let stdout = child.stdout.take().map(|stdout| Box::new(stdout) as BoxedReader);
            let stderr = child.stderr.take().map(|stderr| Box::new(stderr) as BoxedReader);
            Ok(SpawnedForeground {
                child: ForegroundChild {
                    process: Some(ForegroundProcess::Tokio(child)),
                    bridge_pid: bridged.then_some(pid),
                    _bound: bound,
                },
                pid,
                stdin,
                stdout,
                stderr,
                pipe_note: note,
            })
        }
        PtyPlan::Terminal(mut handle) => {
            handle.configure(&mut command)?;
            let child = command.spawn().map_err(|error| {
                anyhow::anyhow!("Cannot start the shell: {error}. Is `bash` installed and on `PATH`?")
            })?;
            // Drop the parent's copies of slave descriptors so EOF propagates cleanly.
            drop(command);
            let pid = child.id().unwrap_or(0);
            let bound = if bridged {
                horon_agent_platform::process::try_end_with_this_process(pid)
            } else {
                None
            };
            let stdin = if has_stdin_channel {
                Some(Box::new(handle.writer()?) as BoxedWriter)
            } else {
                None
            };
            let stdout = Some(Box::new(handle.reader()?) as BoxedReader);
            drop(handle);
            Ok(SpawnedForeground {
                child: ForegroundChild {
                    process: Some(ForegroundProcess::Tokio(child)),
                    bridge_pid: bridged.then_some(pid),
                    _bound: bound,
                },
                pid,
                stdin,
                stdout,
                stderr: None,
                pipe_note: None,
            })
        }
    }
}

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

/// How long the output of a command stays idle after its shell ended before a
/// process still holding the pipes is promoted as a background helper.
const HELPER_GRACE: Duration = Duration::from_secs(1);

/// Hard cap after shell exit when a helper keeps streaming output nonstop.
const HELPER_MAX_WAIT: Duration = Duration::from_secs(3);

/// Brief drain if the foreground deadline fires after the shell already exited,
/// so lines written just before exit reach the output capture.
const DEADLINE_AFTER_EXIT_DRAIN: Duration = Duration::from_millis(50);

/// Poll interval while checking whether post-exit output has gone idle.
const HELPER_POLL: Duration = Duration::from_millis(50);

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
    activity: &super::live_output::PromotedCommand,
    worker: &mut JoinHandle<T>,
    owner: &mut CancelOnDrop,
) -> anyhow::Result<Waited<T>> {
    let shutdown_fut = async {
        match shutdown {
            Some(signal) => signal.notified().await,
            None => std::future::pending::<()>().await,
        }
    };
    let deadline_fut = async {
        match timeout {
            Some(duration) => tokio::time::sleep(duration).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(shutdown_fut, deadline_fut, shell);

    let mut shell_open = true;
    let mut shell_status: Option<ExitStatus> = None;
    let mut shell_exited_at: Option<tokio::time::Instant> = None;
    let mut deadline_hit = false;
    let mut deadline_after_exit: Option<tokio::time::Instant> = None;

    loop {
        let poll_sleep = async {
            if shell_status.is_some() {
                tokio::time::sleep(HELPER_POLL).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            biased;
            _ = &mut shutdown_fut => {
                owner.cancel();
                if let Err(error) = worker.await
                    && !error.is_cancelled()
                {
                    crate::logging::warn(&format!("Could not join the foreground worker during shutdown: {error}"));
                }
                anyhow::bail!("Foreground shell stopped during shutdown");
            }
            result = &mut *worker => return Ok(Waited::Ended(result)),
            res = &mut shell, if shell_open => {
                shell_open = false;
                if let Ok(status) = res {
                    shell_status = Some(status);
                    shell_exited_at = Some(tokio::time::Instant::now());
                }
            }
            () = &mut deadline_fut, if !deadline_hit => {
                deadline_hit = true;
                if shell_status.is_none() {
                    crate::logging::debug("Foreground shell reached its handoff deadline");
                    return Ok(Waited::Deadline);
                }
                deadline_after_exit = Some(tokio::time::Instant::now());
            }
            () = poll_sleep, if shell_status.is_some() => {}
        }

        if let (Some(status), Some(exited_at)) = (shell_status, shell_exited_at) {
            let elapsed = exited_at.elapsed();
            let idle_since_exit = activity.idle_for().min(elapsed);
            let promote = if let Some(hit_at) = deadline_after_exit {
                idle_since_exit >= DEADLINE_AFTER_EXIT_DRAIN || hit_at.elapsed() >= DEADLINE_AFTER_EXIT_DRAIN * 2
            } else {
                idle_since_exit >= HELPER_GRACE || elapsed >= HELPER_MAX_WAIT
            };
            if promote {
                if worker.is_finished() {
                    return Ok(Waited::Ended(worker.await));
                }
                return Ok(Waited::HelperLeft(status));
            }
        }
    }
}

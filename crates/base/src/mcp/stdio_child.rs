//! Direct and package-supervised stdio child lifecycle for [`super::McpClient`].
//!
//! Direct stdio MCP servers are isolated into their own process group/session
//! on Unix (`detach_from_terminal`) and bound to a `KILL_ON_JOB_CLOSE` Job
//! Object on Windows (`try_end_with_this_process`) so cancelling, shutting
//! down, dropping, or crashing terminates both the MCP process and any
//! grandchildren it spawned, and reaps the child without leaving zombies.

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex as StdMutex};
use std::time::Duration;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

const GROUP_STOP_GRACE: Duration = Duration::from_millis(400);
const REAP_TIMEOUT: Duration = Duration::from_secs(1);

static NEXT_DIRECT_ID: AtomicU64 = AtomicU64::new(1);

/// Live direct stdio MCP process-group leaders (`registration_id -> pid`).
///
/// Server shutdown disconnects `SharedMcpPool` and unlocked session managers
/// gracefully first, then calls [`terminate_remaining_direct_children`] as a
/// backstop for busy session-owned or ACP MCP clients whose locks are held.
static ACTIVE_DIRECT_STDIO: LazyLock<StdMutex<HashMap<u64, u32>>> = LazyLock::new(|| StdMutex::new(HashMap::new()));

fn lock_active_direct() -> std::sync::MutexGuard<'static, HashMap<u64, u32>> {
    ACTIVE_DIRECT_STDIO
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) struct DirectStdioChild {
    id: u64,
    pid: u32,
    child: Option<Child>,
    bound: Option<Box<dyn Send + Sync>>,
}

impl DirectStdioChild {
    pub(crate) fn spawn(
        program: &str,
        args: &[String],
        env: &HashMap<String, String>,
        working_dir: Option<&Path>,
    ) -> Result<(Self, ChildStdin, ChildStdout, ChildStderr)> {
        let mut command = Command::new(program);
        command
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        horon_agent_platform::process::detach_from_terminal(command.as_std_mut());
        horon_agent_platform::process::hide_console_window(command.as_std_mut());
        if let Some(dir) = working_dir {
            command.current_dir(dir);
        }
        let mut child = command
            .spawn()
            .with_context(|| super::super::server_entry::spawn_failure(program))?;

        let pid = child.id().unwrap_or(0);
        let bound = horon_agent_platform::process::try_end_with_this_process(pid);
        let stdin = child.stdin.take().context("No stdin")?;
        let stdout = child.stdout.take().context("No stdout")?;
        let stderr = child.stderr.take().context("No stderr")?;
        let id = NEXT_DIRECT_ID.fetch_add(1, Ordering::Relaxed);
        if pid != 0 {
            lock_active_direct().insert(id, pid);
        }

        Ok((
            Self {
                id,
                pid,
                child: Some(child),
                bound,
            },
            stdin,
            stdout,
            stderr,
        ))
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        (self.pid != 0).then_some(self.pid)
    }

    fn is_running(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }

    async fn stop_async(&mut self) {
        lock_active_direct().remove(&self.id);
        self.bound = None;
        let Some(mut child) = self.child.take() else {
            return;
        };
        let pid = self.pid;
        if pid != 0 && horon_agent_platform::process::process_groups_supported() {
            drop(
                tokio::task::spawn_blocking(move || {
                    horon_agent_platform::terminate_process_group(pid, GROUP_STOP_GRACE);
                })
                .await,
            );
        }
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        drop(child.start_kill());
        if tokio::time::timeout(REAP_TIMEOUT, child.wait()).await.is_err() && pid != 0 {
            horon_agent_platform::process::kill_process_group(pid);
            drop(tokio::time::timeout(Duration::from_millis(200), child.wait()).await);
        }
    }

    fn stop_on_drop(&mut self) {
        lock_active_direct().remove(&self.id);
        self.bound = None;
        let Some(mut child) = self.child.take() else {
            return;
        };
        let pid = self.pid;
        if pid != 0 {
            horon_agent_platform::process::kill_process_group(pid);
        }
        drop(child.start_kill());
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            drop(handle.spawn(async move {
                drop(tokio::time::timeout(REAP_TIMEOUT, child.wait()).await);
            }));
        } else {
            let deadline = std::time::Instant::now() + Duration::from_millis(200);
            while std::time::Instant::now() < deadline {
                if !matches!(child.try_wait(), Ok(None)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// The stdio child one connection owns.
pub(crate) enum StdioChild {
    /// Started by this client from the configured command.
    Direct(DirectStdioChild),
    /// Started by the host's package supervision. The process owns its tree,
    /// its pipes' descriptors and the catalog lease that keeps its copy on
    /// disk, so this connection keeps it alive and never signals the tree
    /// itself.
    Supervised(Box<crate::packages::PackageProcess>),
}

impl StdioChild {
    /// Whether the child is still running, without blocking.
    pub(crate) fn is_running(&mut self) -> bool {
        match self {
            Self::Direct(child) => child.is_running(),
            Self::Supervised(process) => matches!(process.try_wait(), Ok(None)),
        }
    }

    /// Stop and reap the child asynchronously after the wire's shutdown frame.
    pub(crate) async fn stop_async(&mut self) {
        match self {
            Self::Direct(child) => child.stop_async().await,
            Self::Supervised(process) => {
                if let Err(error) = process.terminate() {
                    crate::logging::warn(&format!("MCP: could not stop the package child: {error:#}"));
                }
            }
        }
    }

    /// Stop the direct child on `Drop` without blocking the caller.
    pub(crate) fn stop_on_drop(&mut self) {
        if let Self::Direct(child) = self {
            child.stop_on_drop();
        }
    }
}

/// Terminate and reap any direct stdio MCP child groups that are still alive
/// during server/CLI shutdown (for example per-session or ACP MCP servers whose
/// session lock is currently held).
pub(crate) async fn terminate_remaining_direct_children() {
    let pids: Vec<u32> = {
        let mut active = lock_active_direct();
        let mut seen = std::collections::HashSet::new();
        active
            .drain()
            .map(|(_, pid)| pid)
            .filter(|pid| *pid != 0 && seen.insert(*pid))
            .collect()
    };
    if pids.is_empty() {
        return;
    }
    let kills = pids.into_iter().map(|pid| {
        tokio::task::spawn_blocking(move || {
            horon_agent_platform::terminate_process_group(pid, GROUP_STOP_GRACE);
            if let Err(error) = horon_agent_platform::reap_child_process(pid, Duration::from_millis(300)) {
                crate::logging::warn(&format!("MCP shutdown could not reap child pid {pid}: {error}"));
            }
        })
    });
    futures::future::join_all(kills).await;
}

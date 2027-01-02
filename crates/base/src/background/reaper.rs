//! Detached and reload-inherited child reaping for [`BackgroundTaskManager`].
//!
//! `execute_reload_persistable_foreground` spawns detached shells with
//! `setsid()` and drops the `std::process::Child` handle on `hand_over()` so
//! the command can outlive an `exec` reload. Without explicit reaping:
//! - cancelling a detached task kills its process group while leaving the
//!   leader PID as a permanent zombie (`STAT=Z`), because `terminate_process_group`
//!   stops as soon as the leader transitions to zombie without calling `waitpid`;
//! - a detached task that exits naturally stays zombie until a caller happens
//!   to poll `status()`/`list()`;
//! - across an `exec` reload, the replacement daemon image keeps the same PID
//!   and inherits direct children with zero Rust `Child` handles.
//!
//! Safety invariant: [`reap_any_exited_children`] runs strictly once at startup
//! before this process spawns managed children. After startup the `SIGCHLD`
//! watcher only calls `waitpid(specific_pid, WNOHANG)` on explicitly tracked
//! `detached_pids` and startup-snapshotted `inherited_pids`, so it can never
//! steal the exit status of a live managed `Child` handle (`ECHILD`).

use super::*;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

/// How long detached cancel/shutdown waits for the leader to become reapable
/// after its process group was stopped.
const REAP_WAIT: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct ChildReaperState {
    started: AtomicBool,
    detached_pids: std::sync::Mutex<HashMap<u32, String>>,
    inherited_pids: std::sync::Mutex<HashSet<u32>>,
    pre_reaped: std::sync::Mutex<HashMap<u32, i32>>,
}

impl ChildReaperState {
    fn lock_detached(&self) -> std::sync::MutexGuard<'_, HashMap<u32, String>> {
        self.detached_pids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_inherited(&self) -> std::sync::MutexGuard<'_, HashSet<u32>> {
        self.inherited_pids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_pre_reaped(&self) -> std::sync::MutexGuard<'_, HashMap<u32, i32>> {
        self.pre_reaped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn track_detached_pid(&self, pid: u32, task_id: &str) {
        if pid == 0 {
            return;
        }
        self.lock_detached().insert(pid, task_id.to_string());
        self.lock_inherited().remove(&pid);
    }

    pub(super) fn untrack_pid(&self, pid: u32) {
        if pid == 0 {
            return;
        }
        self.lock_detached().remove(&pid);
        self.lock_inherited().remove(&pid);
        self.lock_pre_reaped().remove(&pid);
    }

    fn untrack_inherited(&self, pid: u32) {
        if pid == 0 {
            return;
        }
        self.lock_inherited().remove(&pid);
    }

    fn is_detached_tracked(&self, pid: u32, task_id: &str) -> bool {
        self.lock_detached()
            .get(&pid)
            .is_some_and(|tracked_id| tracked_id == task_id)
    }

    fn is_any_detached_tracked(&self, pid: u32) -> bool {
        self.lock_detached().contains_key(&pid)
    }

    pub(super) fn take_pre_reaped(&self, pid: u32) -> Option<i32> {
        self.lock_pre_reaped().remove(&pid)
    }

    fn record_startup_snapshot(&self, reaped: Vec<(u32, i32)>, inherited: Vec<u32>) {
        if !reaped.is_empty() {
            let mut map = self.lock_pre_reaped();
            for (pid, code) in reaped {
                map.insert(pid, code);
            }
        }
        if !inherited.is_empty() {
            let mut set = self.lock_inherited();
            for pid in inherited {
                if pid != 0 {
                    set.insert(pid);
                }
            }
        }
    }

    fn snapshot_detached(&self) -> Vec<(u32, String)> {
        self.lock_detached()
            .iter()
            .map(|(pid, id)| (*pid, id.clone()))
            .collect()
    }

    fn snapshot_detached_pids(&self) -> HashSet<u32> {
        self.lock_detached().keys().copied().collect()
    }

    fn snapshot_inherited(&self) -> Vec<u32> {
        self.lock_inherited().iter().copied().collect()
    }
}

fn reap_pid_with_warning(pid: u32, context: &str) {
    if let Err(error) = horon_agent_platform::reap_child_process(pid, REAP_WAIT) {
        crate::logging::warn(&format!("background {context} pid {pid} could not be reaped: {error}"));
    }
}

/// Lightweight clone of the parts of [`BackgroundTaskManager`] needed by the
/// asynchronous `SIGCHLD` reaper task.
struct ReaperContext {
    output_dir: PathBuf,
    finalizer: Arc<lifecycle::Finalizer>,
    reaper: Arc<ChildReaperState>,
}

impl ReaperContext {
    fn status_path_for(&self, task_id: &str) -> PathBuf {
        self.output_dir.join(format!("{task_id}.status.json"))
    }

    async fn read_status_file(&self, path: &std::path::Path) -> Option<TaskStatusFile> {
        match fs::read_to_string(path).await {
            Ok(content) => match serde_json::from_str(&content) {
                Ok(status) => Some(status),
                Err(_) => None,
            },
            Err(_) => None,
        }
    }

    async fn seed_running_detached_tasks(&self) {
        let Ok(mut entries) = fs::read_dir(&self.output_dir).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_none_or(|n| !n.ends_with(".status.json"))
            {
                continue;
            }
            let Some(status) = self.read_status_file(&path).await else {
                continue;
            };
            if status.status == BackgroundTaskStatus::Running
                && status.detached
                && let Some(pid) = status.pid
            {
                self.reaper.track_detached_pid(pid, &status.task_id);
            }
        }
    }

    async fn reap_tracked_once(&self) {
        // 1. Reap and finalize tracked detached background tasks first so their
        //    exit codes are captured and preserved into `.status.json`.
        let detached = self.reaper.snapshot_detached();
        for (pid, task_id) in detached {
            // Re-verify right before reaping so a concurrent `cancel_detached_task`
            // (which untracks before signalling) cannot race with a stale snapshot.
            if !self.reaper.is_detached_tracked(pid, &task_id) {
                continue;
            }
            let pre_reaped = self.reaper.take_pre_reaped(pid);
            let reaped_exit = match pre_reaped {
                Some(code) => Some(code),
                None => match horon_agent_platform::try_reap_child_process(pid) {
                    Ok(exit) => exit,
                    Err(error) => {
                        crate::logging::warn(&format!(
                            "background task {task_id} pid {pid} reap check failed: {error}"
                        ));
                        None
                    }
                },
            };
            if reaped_exit.is_none() && horon_agent_platform::is_process_running(pid) {
                continue;
            }
            let status_path = self.status_path_for(&task_id);
            let Some(status) = self.read_status_file(&status_path).await else {
                self.reaper.untrack_pid(pid);
                continue;
            };
            if !self.reaper.is_detached_tracked(pid, &task_id) {
                continue;
            }
            if status.status != BackgroundTaskStatus::Running || !status.detached {
                self.reaper.untrack_pid(pid);
                continue;
            }
            let manager_view = BackgroundTaskManager {
                tasks: Arc::new(RwLock::new(HashMap::new())),
                progress_updates: Arc::new(Mutex::new(())),
                left_groups: left_groups::LeftGroups::default(),
                stall_watchdogs: Arc::new(RwLock::new(HashMap::new())),
                output_dir: self.output_dir.clone(),
                retention: ArtifactRetention::default(),
                retention_policy: ArtifactRetentionPolicy::Preserve,
                in_flight_waits: Arc::new(std::sync::Mutex::new(HashMap::new())),
                sweep_cache: Mutex::new(None),
                finalizer: Arc::clone(&self.finalizer),
                reaper: Arc::clone(&self.reaper),
            };
            manager_view
                .finalize_detached_status_with_exit(status, &status_path, reaped_exit)
                .await;
            self.reaper.untrack_pid(pid);
        }

        // 2. Reap any direct children inherited from before an `exec` reload
        //    that were not associated with a detached background task.
        let inherited = self.reaper.snapshot_inherited();
        for pid in inherited {
            if self.reaper.is_any_detached_tracked(pid) {
                self.reaper.untrack_inherited(pid);
                continue;
            }
            let reaped = match horon_agent_platform::try_reap_child_process(pid) {
                Ok(exit) => exit,
                Err(error) => {
                    crate::logging::warn(&format!("inherited child pid {pid} reap check failed: {error}"));
                    None
                }
            };
            if reaped.is_some() || !horon_agent_platform::is_process_running(pid) {
                self.reaper.untrack_inherited(pid);
            }
        }
    }
}

impl BackgroundTaskManager {
    /// Start the `SIGCHLD`-driven detached and inherited child reaper once.
    ///
    /// Call at daemon startup before spawning any managed child process: the
    /// synchronous preamble collects zombies left behind across an `exec`
    /// reload and snapshots still-running inherited direct children. After
    /// startup only explicitly tracked detached PIDs and that inherited
    /// snapshot are reaped individually.
    pub fn start_child_reaper(&self) -> Option<JoinHandle<()>> {
        if self
            .reaper
            .started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        let already_exited = horon_agent_platform::reap_any_exited_children();
        let inherited = horon_agent_platform::direct_child_pids();
        if !already_exited.is_empty() || !inherited.is_empty() {
            crate::logging::info(&format!(
                "Child reaper startup: reaped {} inherited zombie(s), tracking {} inherited direct child(ren)",
                already_exited.len(),
                inherited.len()
            ));
        }
        self.reaper.record_startup_snapshot(already_exited, inherited);

        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return None;
        };
        let ctx = ReaperContext {
            output_dir: self.output_dir.clone(),
            finalizer: Arc::clone(&self.finalizer),
            reaper: Arc::clone(&self.reaper),
        };
        Some(runtime.spawn(async move {
            let mut exits = horon_agent_platform::signal::ChildExits::watch();
            ctx.seed_running_detached_tasks().await;
            ctx.reap_tracked_once().await;
            loop {
                exits.next().await;
                ctx.reap_tracked_once().await;
            }
        }))
    }

    pub(super) async fn cancel_detached_task(&self, task_id: &str, graceful_timeout: Duration) -> Result<bool> {
        let status_path = self.status_path_for(task_id);
        let Some(mut status) = self.read_status_file(&status_path).await else {
            return Ok(false);
        };
        status = self.finalize_detached_status_if_needed(status, &status_path).await;
        if status.status != BackgroundTaskStatus::Running || !status.detached {
            return Ok(false);
        }

        let Some(pid) = status.pid else {
            return Ok(false);
        };
        // Unregister BEFORE signalling so the SIGCHLD reaper cannot race and
        // finalize the task as a plain non-cancelled exit before we record
        // `CANCELLED_BY_USER`.
        self.unleave_group(pid);
        self.reaper.untrack_pid(pid);

        // Confirmed running and detached: this call is what ends it, so the
        // transition below is a cancellation.
        self.finalizer.mark_cancelled(task_id);

        // Ask the group to stop, wait up to the grace period, force it, and
        // collect the leader's exit status so no zombie remains.
        let termination = tokio::task::spawn_blocking(move || {
            horon_agent_platform::terminate_process_group(pid, graceful_timeout);
            reap_pid_with_warning(pid, "detached cancel");
        });
        drop(termination.await);

        let completed_at = Timestamp::now();
        status.status = BackgroundTaskStatus::Failed;
        status.exit_code = None;
        status.error = Some(model::CANCELLED_BY_USER.to_string());
        status.completed_at = Some(completed_at.to_rfc3339());
        status.duration_secs = elapsed_secs(&status.started_at, completed_at);
        let event_status = status.status.clone();
        let event_exit_code = status.exit_code;
        let event_error = status.error.clone();
        push_task_event(
            &mut status,
            terminal_event_record(event_status, event_exit_code, event_error.as_deref()),
        );
        self.write_status_file(&status_path, &status).await;
        if self.emit_finalized(&status, true) {
            return Ok(true);
        }
        Ok(!self.finalizer.take_cancelled(task_id))
    }

    /// Stop any helper process groups left behind by finished foreground shells
    /// without acquiring the `tasks` write lock.
    ///
    /// Safe to call while holding [`Self::try_idle_guard`] (which already
    /// proves no in-process background tasks are active), avoiding a
    /// read-to-write self-deadlock on `self.tasks`.
    pub async fn stop_left_groups(&self) -> usize {
        let left = self.left_groups.take_live();
        if left.is_empty() {
            return 0;
        }
        let mut seen = HashSet::with_capacity(left.len());
        let groups: Vec<_> = left
            .into_iter()
            .filter(|pid| seen.insert(*pid))
            .map(|pid| {
                tokio::task::spawn_blocking(move || {
                    horon_agent_platform::terminate_process_group(pid, CANCEL_GRACE);
                    reap_pid_with_warning(pid, "left group shutdown");
                })
            })
            .collect();
        let count = groups.len();
        futures::future::join_all(groups).await;
        count
    }

    /// Stop and reap every running `detached: true` task owned by this server
    /// process (either registered in this image or currently a direct child of
    /// this PID) when the server itself is terminating.
    ///
    /// Never called during `exec` reload, where detached tasks intentionally
    /// survive and are watched by the replacement daemon image. Never touches
    /// detached tasks parented by a different `horon-agent` server process.
    pub async fn stop_detached_children(&self, why: &str) -> usize {
        let direct_children: HashSet<u32> = horon_agent_platform::direct_child_pids().into_iter().collect();
        let tracked = self.reaper.snapshot_detached_pids();
        if direct_children.is_empty() && tracked.is_empty() {
            return 0;
        }

        let Ok(mut entries) = fs::read_dir(&self.output_dir).await else {
            return 0;
        };
        let mut to_stop: Vec<(PathBuf, TaskStatusFile, u32)> = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_none_or(|n| !n.ends_with(".status.json"))
            {
                continue;
            }
            let Some(status) = self.read_status_file(&path).await else {
                continue;
            };
            if status.status != BackgroundTaskStatus::Running || !status.detached {
                continue;
            }
            let Some(pid) = status.pid else {
                continue;
            };
            if tracked.contains(&pid) || direct_children.contains(&pid) {
                self.unleave_group(pid);
                self.reaper.untrack_pid(pid);
                to_stop.push((path, status, pid));
            }
        }
        if to_stop.is_empty() {
            return 0;
        }

        let mut kills = Vec::with_capacity(to_stop.len());
        for (_, _, pid) in &to_stop {
            let pid = *pid;
            kills.push(tokio::task::spawn_blocking(move || {
                horon_agent_platform::terminate_process_group(pid, CANCEL_GRACE);
                reap_pid_with_warning(pid, "detached shutdown");
            }));
        }
        futures::future::join_all(kills).await;

        let mut finalized = 0;
        for (status_path, mut status, _) in to_stop {
            let completed_at = Timestamp::now();
            let error = why.to_string();
            status.status = BackgroundTaskStatus::Failed;
            status.exit_code = None;
            status.error = Some(error.clone());
            status.completed_at = Some(completed_at.to_rfc3339());
            status.duration_secs = elapsed_secs(&status.started_at, completed_at);
            push_task_event(
                &mut status,
                terminal_event_record(BackgroundTaskStatus::Failed, None, Some(&error)),
            );
            self.write_status_file(&status_path, &status).await;
            self.emit_finalized(&status, false);
            finalized += 1;
        }
        finalized
    }
}
